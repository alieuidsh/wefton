mod spawn;
mod spawn_model;
mod spawn_parts;
pub(crate) use spawn_parts::record_fields;

/// The one agent-name rule (names in any language, id stays ASCII),
/// shared by spawn and dispatch.
pub fn valid_agent_name(name: &str) -> bool {
    spawn_parts::valid_name(name)
}

#[derive(Clone)]
pub struct AgentLifecycle {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    _models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _registry: std::sync::Arc<crate::agent_registry::AgentRegistry>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    background_worker_copy: bool,
}

impl AgentLifecycle {
    /// A detached worker copy can take longer than the project lock should
    /// be held. Only the workspace remains locked while Git is running.
    pub fn with_background_worker_copy(mut self) -> Self {
        self.background_worker_copy = true;
        self
    }
}

pub fn agent_lifecycle(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    _models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _registry: std::sync::Arc<crate::agent_registry::AgentRegistry>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::agent_lifecycle::AgentLifecycle {
    AgentLifecycle {
        _state,
        _projects,
        _models,
        _plugins,
        _registry,
        _clock,
        background_worker_copy: false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRequest {
    pub project_id: String,
    pub role: wefton_policy_rules::rbac::AgentRole,
    pub actor: String,
    pub runtime: Option<String>,
    pub parent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree: Option<String>,
    pub worktree_of: Option<String>,
    pub refs: Vec<crate::agent_registry::AgentRef>,
    pub options: Vec<String>,
    pub no_create_worktree: bool,
    pub purpose: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeChoice {
    pub id: String,
    pub note: String,
}

pub fn choose_runtime(
    _lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    _project_id: &str,
    _role: wefton_policy_rules::rbac::AgentRole,
    _worktree_of: Option<&str>,
) -> Result<crate::agent_lifecycle::RuntimeChoice, wefton_foundation::core_error::WeftonError> {
    spawn::choose_runtime(_lifecycle, _project_id, _role, _worktree_of)
}

pub fn validate_spawn_model(
    _policy: &wefton_model_rules::model_policy::ModelPolicy,
    _runtime: &str,
    _model: Option<&str>,
    _effort: Option<&str>,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    spawn_model::validate(_policy, _runtime, _model, _effort)
}

/// Validate a human's explicit model selection, allowing a new CLI model.
pub fn validate_spawn_model_explicit(
    policy: &wefton_model_rules::model_policy::ModelPolicy,
    runtime: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    spawn_model::validate_explicit(policy, runtime, model, effort)
}

/// Read-only form of the model check `spawn` runs, so a preflight can report
/// the identical refusal before any write.
pub fn check_spawn_model(
    lifecycle: &AgentLifecycle,
    runtime: &str,
    role: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_policy_rules::rbac::AgentRole;
    let role = match role {
        "leader" => AgentRole::Leader,
        "reviewer" => AgentRole::Reviewer,
        "researcher" => AgentRole::Researcher,
        "dispatcher" => AgentRole::Dispatcher,
        "integrator" => AgentRole::Integrator,
        _ => AgentRole::Worker,
    };
    spawn_parts::model(lifecycle, runtime, &role, model, effort, None).map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnResult {
    pub agent: crate::agent_registry::AgentRecord,
    pub note: Option<String>,
    pub warnings: Vec<String>,
    pub worktree: Option<wefton_feature_ports::projects::WorktreeRecord>,
}

pub fn spawn_agent(
    _lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    _request: &crate::agent_lifecycle::SpawnRequest,
) -> Result<crate::agent_lifecycle::SpawnResult, wefton_foundation::core_error::WeftonError> {
    spawn::spawn(_lifecycle, _request, None, false).map(|(result, _)| result)
}

pub(crate) fn spawn_for_request(
    lifecycle: &AgentLifecycle,
    request: &SpawnRequest,
    request_id: Option<&str>,
) -> Result<SpawnResult, wefton_foundation::core_error::WeftonError> {
    spawn::spawn(lifecycle, request, request_id, false).map(|(result, _)| result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchSpawnStatus {
    Created,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSpawnError {
    pub code: wefton_foundation::core_error::ErrorCode,
    pub message: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSpawnResult {
    pub index: usize,
    pub name: Option<String>,
    pub status: crate::agent_lifecycle::BatchSpawnStatus,
    pub agent: Option<crate::agent_registry::AgentRecord>,
    pub error: Option<crate::agent_lifecycle::BatchSpawnError>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSpawnCounts {
    pub created: u64,
    pub failed: u64,
    pub skipped: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSpawnReport {
    pub results: Vec<crate::agent_lifecycle::BatchSpawnResult>,
    pub counts: crate::agent_lifecycle::BatchSpawnCounts,
}

#[rustfmt::skip]
#[allow(missing_docs)]
pub fn spawn_batch(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    entries: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::agent_lifecycle::BatchSpawnReport, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_policy_rules::rbac::AgentRole;
    let JsonValue::Array(entries) = entries else { return Err(spawn::error(ErrorCode::InvalidInput, "batch_invalid", "batch must be an array")); };
    let mut counts = BatchSpawnCounts { created: 0, failed: 0, skipped: 0, total: entries.len() as u64 };
    let mut results = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let fields = match entry { JsonValue::Object(fields) => Some(fields), _ => None };
        let text = |key: &str| fields.and_then(|f| f.get(key)).and_then(|value| match value { JsonValue::String(value) => Some(value.clone()), _ => None });
        let name = text("name");
        let parsed = || -> Result<(SpawnRequest, Option<String>), wefton_foundation::core_error::WeftonError> {
            let fields = fields.ok_or_else(|| spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "batch entry must be an object"))?;
            if name.as_deref().is_none_or(|value| value.trim().is_empty()) {
                return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "batch entry requires a name"));
            }
            for key in ["projectId", "role", "actor", "runtime", "runtimePluginId", "parent", "parentAgentId", "model", "modelId", "effort", "worktree", "worktreeOf", "purpose", "name", "requestId"] {
                if !matches!(fields.get(key), None | Some(JsonValue::Null) | Some(JsonValue::String(_))) {
                    return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid batch field"));
                }
            }
            if text("requestId").is_some_and(|id| id.trim().is_empty()) {
                return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid request id"));
            }
            let required = |key| text(key).filter(|value| !value.is_empty()).ok_or_else(|| spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "batch entry is missing a required field"));
            let role = match required("role")?.as_str() { "leader" => AgentRole::Leader, "worker" => AgentRole::Worker, "reviewer" => AgentRole::Reviewer, _ => return Err(spawn::error(ErrorCode::InvalidInput, "role_invalid", "invalid role")) };
            let options = match fields.get("options") { None | Some(JsonValue::Null) => Vec::new(), Some(JsonValue::Array(values)) => values.iter().map(|value| match value { JsonValue::String(value) => Ok(value.clone()), _ => Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid options")) }).collect::<Result<Vec<_>, _>>()?, _ => return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid options")) };
            let no_create_worktree = match fields.get("noCreateWorktree") { None | Some(JsonValue::Null) => false, Some(JsonValue::Bool(value)) => *value, _ => return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid worktree flag")) };
            let refs = match fields.get("refs") { None | Some(JsonValue::Null) => Vec::new(), Some(JsonValue::Array(values)) => values.iter().map(|value| {
                let JsonValue::Object(fields) = value else { return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid ref")); };
                let field = |name| match fields.get(name) { Some(JsonValue::String(value)) => Ok(value.clone()), _ => Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid ref")) };
                Ok(crate::agent_registry::AgentRef { agent_id: field("agentId").or_else(|_| field("agent"))?, alias: field("alias")? })
            }).collect::<Result<Vec<_>, _>>()?, _ => return Err(spawn::error(ErrorCode::InvalidInput, "batch_entry_invalid", "invalid refs")) };
            Ok((SpawnRequest { project_id: required("projectId")?, role, actor: required("actor")?, runtime: text("runtime").or_else(|| text("runtimePluginId")), parent: text("parent").or_else(|| text("parentAgentId")), model: text("model").or_else(|| text("modelId")), effort: text("effort"), worktree: text("worktree"), worktree_of: text("worktreeOf"), refs, options, no_create_worktree, purpose: text("purpose"), name: name.clone() }, text("requestId")))
        };
        let result = parsed().and_then(|(request, _)| spawn::spawn(lifecycle, &request, None, true));
        let (status, agent, error, warnings) = match result {
            Ok((result, true)) => { counts.skipped += 1; (BatchSpawnStatus::Skipped, Some(result.agent), None, result.warnings) },
            Ok((result, false)) => { counts.created += 1; (BatchSpawnStatus::Created, Some(result.agent), None, result.warnings) },
            Err(error) => { counts.failed += 1; let reason = match error.details.get("reason") { Some(JsonValue::String(reason)) => Some(reason.clone()), _ => None }; (BatchSpawnStatus::Failed, None, Some(BatchSpawnError { code: error.code, message: error.message, reason }), Vec::new()) },
        };
        results.push(BatchSpawnResult { index, name, status, agent, error, warnings });
    }
    Ok(BatchSpawnReport { results, counts })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetireRequest {
    pub agent: Option<String>,
    pub actor: String,
    pub project_id: Option<String>,
    pub keep_refs: bool,
    pub keep_state: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetireResult {
    pub agent: crate::agent_registry::AgentRecord,
    pub affected_refs: Vec<crate::agent_registry::AffectedRef>,
    pub warnings: Vec<String>,
}

/// One open task a retiring seat still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldTask {
    /// The task id.
    pub task: String,
    /// How the seat holds it: `worker` (`assignee`) or `reviewer`
    /// (`reviewerAgentId`).
    pub role: &'static str,
    /// The task state (`unknown` when the row names none).
    pub state: String,
    /// A free seat of the taking role that the printed handover names,
    /// if one is free; without one the refusal uses words, never a
    /// placeholder.
    pub target: Option<String>,
    part: Option<(String, String)>,
    diversity_override: bool,
}

/// How many held tasks a refusal lists; the rest is a count.
const HELD_TASK_LIST_CAP: usize = 20;

/// How many held rows the refusal scan reads before it stops counting:
/// the list shows the first [`HELD_TASK_LIST_CAP`], the rest is a
/// count. Only a scan that truly overflows (or more matches than this)
/// reports `seat_tasks_unverifiable`.
const HELD_TASK_PROBE_CAP: usize = 1024;

const IDLE_SEAT_CAP: usize = 64;
const REVIEW_PART_CAP: usize = 4;

/// Take one bounded roster snapshot per role. On overflow or failure
/// suggest nobody. The smallest eligible id wins for each task.
fn idle_seats(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    seat: &str,
    role: &str,
) -> Vec<String> {
    use wefton_state_ports::store::Bounded;
    // IDLE describes a turn: seats holding unfinished work take no
    // handover either. An unreadable occupancy scan suggests nobody.
    let Ok(excluded) = occupied_seats(store, project, role) else {
        return Vec::new();
    };
    let rows = match store.list_bounded(
        "agents",
        &|row| {
            row.id != seat
                && !excluded.contains(&row.id)
                && wefton_feature_ports::task_wait::handover_candidate(row, project, role)
        },
        // Apply the cap after excluding this task's other reviewers.
        IDLE_SEAT_CAP
            + if role == "reviewer" {
                REVIEW_PART_CAP
            } else {
                0
            },
        100_000,
    ) {
        Ok(Bounded::Complete(rows)) => rows,
        _ => return Vec::new(),
    };
    let mut ids: Vec<_> = rows.into_iter().map(|row| row.id).collect();
    ids.sort_unstable();
    ids
}

/// Whether a reviewer-held task still waits on its reviewer: a
/// recorded verdict or a policy skip needs no reviewer anymore. The
/// same settled arms the task's own next step reads, so the retire
/// decision and the inbox never disagree about a review.
fn reviewer_awaited(
    store: &dyn wefton_state_ports::store::StorePort,
    row: &wefton_state_ports::store::StoredRecord,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    // A review that cannot be read fails closed, like an overflowing
    // scan: the caller says the seat is unverifiable instead of
    // blocking retirement on a review that may be settled.
    let situation = wefton_feature_ports::task_wait::review_situation(store, row)?;
    Ok(!matches!(
        situation,
        wefton_feature_ports::task_wait::ReviewWait::Verdict { .. }
            | wefton_feature_ports::task_wait::ReviewWait::DeliveredUnreviewed(_)
    ))
}

/// A part belongs to its own reviewer until that part settles. The
/// task-level reviewer is just the most recent assignment in a split.
fn current_parts(
    row: &wefton_state_ports::store::StoredRecord,
) -> Option<&std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>> {
    use wefton_feature_ports::required_checks::{number, object};
    let revision = number(&row.fields, "reportRevision")?;
    if number(&row.fields, "reviewPartsRevision") != Some(revision)
        || number(&row.fields, "reviewPartsSuperseded") == Some(revision)
    {
        return None;
    }
    object(row.fields.get("reviewParts")?).filter(|parts| !parts.is_empty())
}

fn part_awaited(row: &wefton_state_ports::store::StoredRecord, name: &str) -> bool {
    use wefton_feature_ports::required_checks::{object, string};
    let verdict = row
        .fields
        .get("reviewPartVerdicts")
        .and_then(object)
        .and_then(|v| v.get(name))
        .and_then(object)
        .and_then(|v| string(v, "verdict"));
    let waiting = row
        .fields
        .get("reviewExportReask")
        .and_then(object)
        .is_some_and(|v| v.contains_key(name));
    waiting || !matches!(verdict, Some("PASS" | "FAIL"))
}

/// IDLE describes a turn. Handover suggestions must also exclude seats
/// holding unfinished whole work: a worker's open task or a whole
/// review. Split parts stay per-task instead: a part reviewer may take
/// another task's part, only never a second part of the same task.
pub fn occupied_seats(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    role: &str,
) -> Result<std::collections::BTreeSet<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::required_checks::string;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::store::Bounded;
    let limit = || WeftonError {
        code: ErrorCode::LimitExceeded,
        message: "Cannot verify which seats hold open tasks / 無法確認哪些席位仍有未結束的任務"
            .into(),
        details: Default::default(),
    };
    let Bounded::Complete(rows) = store.list_bounded(
        "tasks",
        &|row| {
            string(&row.fields, "projectId") == Some(project)
                && !matches!(string(&row.fields, "state"), Some("DONE" | "CANCELLED"))
                && if role == "worker" {
                    string(&row.fields, "assignee").is_some()
                } else {
                    string(&row.fields, "reviewerAgentId").is_some() || current_parts(row).is_some()
                }
        },
        HELD_TASK_PROBE_CAP,
        1_000_000,
    )?
    else {
        return Err(limit());
    };
    let mut occupied = std::collections::BTreeSet::new();
    for row in &rows {
        if role == "worker" {
            if let Some(id) = string(&row.fields, "assignee") {
                occupied.insert(id.to_owned());
            }
        } else if wefton_feature_ports::messages::review_waiver_for_current(&row.fields).is_none()
            && let Some(id) = string(&row.fields, "reviewerAgentId")
            && reviewer_awaited(store, row)?
        {
            occupied.insert(id.to_owned());
        }
    }
    Ok(occupied)
}

fn open_tasks_of(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    seat: &str,
) -> Result<(Vec<HeldTask>, bool), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::required_checks::{object, string};
    use wefton_feature_ports::task_wait::pending_handover_target;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::Bounded;
    const SCAN_CAP: usize = 1_000_000;
    let rows = match store.list_bounded(
        "tasks",
        &|row| {
            let held = string(&row.fields, "assignee") == Some(seat)
                || pending_handover_target(row) == Some(seat)
                || string(&row.fields, "reviewerAgentId") == Some(seat)
                || current_parts(row).is_some_and(|parts| {
                    parts.len() > REVIEW_PART_CAP
                        || parts.values().any(|part| {
                            object(part).and_then(|entry| string(entry, "reviewer")) == Some(seat)
                        })
                });
            held && wefton_feature_ports::task_wait::delivery_task(row)
                && !matches!(
                    row.fields.get("state"),
                    Some(JsonValue::String(state)) if matches!(state.as_str(), "DONE" | "CANCELLED")
                )
        },
        HELD_TASK_PROBE_CAP,
        SCAN_CAP,
    )? {
        Bounded::Complete(rows) => rows,
        // A scan that truly overflows — or more held rows than the
        // probe reads — fails closed: the refusal cannot name them.
        Bounded::Exceeded { .. } => {
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: format!(
                    "cannot verify whether seat {seat} still holds open tasks / 無法確認席位 {seat} 是否仍有未結束的任務"
                ),
                details: [(
                    "reason".into(),
                    JsonValue::String("seat_tasks_unverifiable".into()),
                )]
                .into(),
            });
        }
    };
    let mut held = Vec::new();
    let mut occupied = std::collections::BTreeSet::new();
    for row in &rows {
        let state = match row.fields.get("state") {
            Some(JsonValue::String(state)) => state.clone(),
            _ => "unknown".to_string(),
        };
        let pending = pending_handover_target(row);
        if string(&row.fields, "assignee") == Some(seat) || pending == Some(seat) {
            // Before ownership moves, both seats are needed. The only
            // retry is to the recorded destination while it is live.
            let target = match pending {
                Some(to)
                    if to == seat
                        || !store
                            .get("agents", to)?
                            .as_ref()
                            .is_some_and(wefton_feature_ports::request::retired) =>
                {
                    Some(to.to_owned())
                }
                _ => None,
            };
            held.push(HeldTask {
                task: row.id.clone(),
                role: "worker",
                state: state.clone(),
                target,
                part: None,
                diversity_override: false,
            });
        }
        if wefton_feature_ports::messages::review_waiver_for_current(&row.fields).is_some() {
            continue;
        }
        let mut review = |part| {
            held.push(HeldTask {
                task: row.id.clone(),
                role: "reviewer",
                state: state.clone(),
                target: None,
                part,
                diversity_override: row.fields.get("reviewDiversityOverride")
                    == Some(&JsonValue::Bool(true)),
            })
        };
        if let Some(parts) = current_parts(row) {
            if parts.len() > REVIEW_PART_CAP {
                return Err(WeftonError {
                    code: ErrorCode::LimitExceeded,
                    message: format!(
                        "Cannot verify the review parts for task {0}: more than {REVIEW_PART_CAP} parts / 無法確認任務 {0} 的審查分區，已超過 {REVIEW_PART_CAP} 個分區",
                        row.id
                    ),
                    details: [(
                        "reason".into(),
                        JsonValue::String("seat_review_unverifiable".into()),
                    )]
                    .into(),
                });
            }
            for (name, entry) in parts {
                let Some(entry) = object(entry) else { continue };
                if !part_awaited(row, name) {
                    continue;
                }
                if let Some(reviewer) = string(entry, "reviewer") {
                    occupied.insert((row.id.as_str(), reviewer));
                    if reviewer == seat {
                        review(Some((
                            name.clone(),
                            string(entry, "area").unwrap_or_default().to_owned(),
                        )));
                    }
                }
            }
        } else if string(&row.fields, "reviewerAgentId") == Some(seat)
            && reviewer_awaited(store, row).map_err(|error| {
                WeftonError {
                    code: error.code,
                    message: format!(
                        "cannot verify whether seat {seat} still holds an open review for task {}: {} / 無法確認席位 {seat} 在任務 {} 是否仍有未結束的審查：{}",
                        row.id, error.message, row.id, error.message
                    ),
                    details: [(
                        "reason".into(),
                        JsonValue::String("seat_review_unverifiable".into()),
                    )]
                    .into(),
                }
            })?
        {
            review(None);
        }
    }
    held.sort_by(|left, right| left.task.cmp(&right.task).then(left.role.cmp(right.role)));
    let more = held.len() > HELD_TASK_LIST_CAP;
    held.truncate(HELD_TASK_LIST_CAP);
    let candidates = |role| {
        if held
            .iter()
            .any(|entry| entry.role == role && entry.target.is_none())
        {
            idle_seats(store, project, seat, role)
        } else {
            Vec::new()
        }
    };
    let workers = candidates("worker");
    let reviewers = candidates("reviewer");
    for entry in &mut held {
        if entry.target.is_some() {
            continue;
        }
        entry.target = match entry.role {
            "reviewer" => {
                let mut available = reviewers
                    .iter()
                    .filter(|id| !occupied.contains(&(entry.task.as_str(), id.as_str())));
                if available.clone().count() > IDLE_SEAT_CAP {
                    None
                } else {
                    available.next()
                }
            }
            _ => workers.first(),
        }
        .cloned();
    }
    Ok((held, more))
}

/// The refusal for a seat that still holds open tasks: the reason, the
/// project, the held list (each with the role that decides the
/// handover command, and a free taking seat when one is free), and
/// whether the list was capped.
fn open_tasks_refusal(
    seat: &str,
    project: &str,
    held: &[HeldTask],
    more: bool,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let listed = held
        .iter()
        .map(|entry| format!("{} ({}, {})", entry.task, entry.role, entry.state))
        .collect::<Vec<_>>()
        .join(", ");
    let tail = if more { ", and more" } else { "" };
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("agent_has_open_tasks".into()),
    );
    details.insert("agentId".into(), JsonValue::String(seat.to_string()));
    details.insert("projectId".into(), JsonValue::String(project.to_string()));
    details.insert(
        "tasks".into(),
        JsonValue::Array(
            held.iter()
                .map(|entry| {
                    JsonValue::Object(
                        [
                            ("task".to_string(), JsonValue::String(entry.task.clone())),
                            (
                                "role".to_string(),
                                JsonValue::String(entry.role.to_string()),
                            ),
                            (
                                "part".into(),
                                entry.part.as_ref().map_or(JsonValue::Null, |(part, _)| {
                                    JsonValue::String(part.clone())
                                }),
                            ),
                            (
                                "area".into(),
                                entry.part.as_ref().map_or(JsonValue::Null, |(_, area)| {
                                    JsonValue::String(area.clone())
                                }),
                            ),
                            (
                                "overrideDiversity".into(),
                                JsonValue::Bool(entry.diversity_override),
                            ),
                            ("state".to_string(), JsonValue::String(entry.state.clone())),
                            (
                                "target".to_string(),
                                entry
                                    .target
                                    .clone()
                                    .map_or(JsonValue::Null, JsonValue::String),
                            ),
                        ]
                        .into(),
                    )
                })
                .collect(),
        ),
    );
    details.insert("truncated".into(), JsonValue::Bool(more));
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "agent {seat} still holds open tasks: {listed}{tail}; hand each worker task over first with task hand-over, and give each review to another reviewer with review assign or wait for it to finish / 代理 {seat} 仍有未結束的任務：{listed}{tail}；請先以 task hand-over 逐一移交工人任務，並以 review assign 將每項審查交給另一位審查者或等待其完成"
        ),
        details,
    }
}

/// The expired-lease refusal for a retire actor whose lease row still
/// names it and was not released; `None` otherwise.
fn retire_expired_refusal(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    project: &str,
    actor: &str,
) -> Option<wefton_foundation::core_error::WeftonError> {
    let row = lifecycle
        ._state
        .project_store(project)
        .ok()?
        .get("leases", project)
        .ok()??;
    wefton_policy_rules::lead::expired_holder(
        &row.fields,
        &crate::lease_store::lease_time_text(lifecycle._clock.now()),
        actor,
        project,
        "agent retire",
    )
}

#[rustfmt::skip]
pub fn retire_agent(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    request: &crate::agent_lifecycle::RetireRequest,
) -> Result<Vec<crate::agent_lifecycle::RetireResult>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::{AuditObligation, AuditedChange};

    let fail = |code, reason: &str| wefton_foundation::core_error::WeftonError {
        code,
        message: match reason {
            "agent_busy" => "Wait for the turn to end. Check wefton agent list --project <id> / 請等待回合結束並查看代理清單。".into(),
            "has_live_children" => "Check wefton agent list --project <id> and retire the child agents first / 請先查看清單並讓子代理退役。".into(),
            "retired_refs_unavailable" => "Other seats refer to this agent. To preserve the references use wefton agent retire <agent> --keep-refs / 其他席位仍參照此代理。請加 --keep-refs 保留參照。".into(),
            _ => format!("agent retirement refused (reason: {reason})"),
        },
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))].into(),
    };
    require_principal_shape(&request.actor, "agent retire")?;
    let reference = request.agent.as_deref().filter(|id| !id.is_empty())
        .ok_or_else(|| fail(ErrorCode::InvalidInput, "agent_required"))?;
    // A stated project judges before any lookup, so a missing or foreign id
    // answers the same refusal. Without one, resolve first, then judge the
    // located project — and when the lookup itself fails, judge the bare
    // actor instead of leaking whether the id exists.
    let stated = request.project_id.as_deref().filter(|project| !project.is_empty());
    if let Some(project) = stated {
        use wefton_feature_ports::agents::AgentService;
        let holder = lifecycle._registry.current_leader(project).ok().flatten();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: &request.actor,
            leader_id: holder.as_deref(),
        }) {
            if let Some(error) = retire_expired_refusal(lifecycle, project, &request.actor) {
                return Err(error);
            }
            return Err(wefton_policy_rules::lead::leader_required(
                "agent retire",
                Some(project),
                holder.as_deref(),
            ));
        }
    }
    let id = crate::agent_registry::resolve_agent_id(&lifecycle._registry, reference, request.project_id.as_deref()).map_err(|error| {
        if stated.is_some() || is_person(&request.actor) { error } else {
            wefton_policy_rules::lead::leader_required("agent retire", None, None)
        }
    })?;
    let located = crate::agent_registry::get_agent(&lifecycle._registry, &id).map_err(|error| {
        if error.code == ErrorCode::NotFound && stated.is_none() && !is_person(&request.actor) {
            return wefton_policy_rules::lead::leader_required("agent retire", None, None);
        }
        if error.code == ErrorCode::NotFound { fail(ErrorCode::NotFound, "agent_not_found") } else { error }
    })?;
    if request.project_id.as_ref().is_some_and(|project| project != &located.project_id) {
        return Err(fail(ErrorCode::NotFound, "agent_not_found"));
    }
    let store = lifecycle._state.project_store(&located.project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            store, &located.project_id,
        )?;
        // Only the top authority retires: a person, or the agent that holds the
        // project's live lease now. A cross-project, former, or foreign leader
        // never matches this project's holder. An unverifiable holder fails
        // closed, except a person never needs the lookup.
        {
            use wefton_feature_ports::agents::AgentService;
            let holder = lifecycle._registry.current_leader(&located.project_id).ok().flatten();
            if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor: &request.actor,
                leader_id: holder.as_deref(),
            }) {
                if let Some(error) =
                    retire_expired_refusal(lifecycle, &located.project_id, &request.actor)
                {
                    return Err(error);
                }
                return Err(wefton_policy_rules::lead::leader_required(
                    "agent retire",
                    Some(&located.project_id),
                    holder.as_deref(),
                ));
            }
        }
        let mut stored = store.get("agents", &id)?
            .ok_or_else(|| fail(ErrorCode::NotFound, "agent_not_found"))?;
        let mut agent = crate::agent_registry::decode_agent(&stored)
            .filter(|agent| agent.project_id == located.project_id)
            .ok_or_else(|| fail(ErrorCode::IntegrityFailure, "agent_record_invalid"))?;
        if agent.status == crate::agent_registry::AgentStatus::Retired {
            agent.current_turn = None;
            return Ok(vec![RetireResult { agent, affected_refs: Vec::new(), warnings: vec!["Already retired. The stored retirement is unchanged. / 已退役，原退役紀錄未變更。".into()] }]);
        }
        if agent.status != crate::agent_registry::AgentStatus::Idle
            || !matches!(stored.fields.get("currentTurn"), None | Some(JsonValue::Null))
        {
            return Err(fail(ErrorCode::Conflict, "agent_busy"));
        }
        let wefton_state_ports::store::Bounded::Complete(rows) =
            store.list_bounded("agents", &|_| true, 100_000, 100_000)?
        else {
            return Err(fail(ErrorCode::LimitExceeded, "seat_tasks_unverifiable"));
        };
        if rows.iter().any(|row| matches!(row.fields.get("parentAgentId"), Some(JsonValue::String(parent)) if parent == &id)
            && matches!(row.fields.get("projectId"), Some(JsonValue::String(project)) if project == &agent.project_id)
            && !matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED")) {
            return Err(fail(ErrorCode::InvalidTransition, "has_live_children"));
        }
        if !request.keep_refs && rows.iter().any(|row| {
            matches!(row.fields.get("projectId"), Some(JsonValue::String(project)) if project == &agent.project_id)
                && matches!(row.fields.get("refs"), Some(JsonValue::Array(refs)) if refs.iter().any(|reference| matches!(reference, JsonValue::Object(fields) if matches!(fields.get("agentId"), Some(JsonValue::String(target)) if target == &id))))
        }) {
            return Err(fail(ErrorCode::Unsupported, "retired_refs_unavailable"));
        }
        // A report can still need rework or a conflict resolution.
        let (held, more) = open_tasks_of(store, &agent.project_id, &id)?;
        if !held.is_empty() {
            return Err(open_tasks_refusal(&id, &agent.project_id, &held, more));
        }
        let now = lifecycle._clock.now();
        let iso = crate::runner_svc::iso_from_time(now).ok_or_else(|| fail(ErrorCode::InvalidInput, "time_out_of_range"))?;
        let retired_at = crate::agent_registry::parse_iso_time(&iso).ok_or_else(|| fail(ErrorCode::InvalidInput, "time_out_of_range"))?;
        let event_id = format!("agent.retire:{}:{}", id, stored.version);
        let key = format!("audit.obligation/{}", event_id.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        let data = JsonValue::Object([
            ("agentId".to_string(), JsonValue::String(id.clone())),
            ("outboxKey".to_string(), JsonValue::String(key.clone())),
            ("gate".to_string(), JsonValue::String("B7".into())),
            ("actor".to_string(), JsonValue::String(request.actor.clone())),
            ("before".to_string(), stored.fields.get("status").cloned().unwrap_or(JsonValue::Null)),
            ("after".to_string(), JsonValue::String("RETIRED".into())),
        ].into());
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &request.actor, "agent.retire", &JsonValue::String(format!("project:{}", agent.project_id)),
            &JsonValue::Null, &data, &wefton_foundation::redact::held_value_registry(),
        )?;
        stored.fields.insert("status".into(), JsonValue::String("RETIRED".into()));
        stored.fields.insert("retiredAt".into(), JsonValue::String(iso));
        stored.fields.insert("retiredBy".into(), JsonValue::String(request.actor.clone()));
        stored.fields.insert("keepState".into(), JsonValue::Bool(request.keep_state));
        let mut changes = vec![AuditedChange::Replace { collection: "agents".into(), record: stored }];
        let mut obligations = vec![AuditObligation { key, after_seq: 0, event }];
        if let Some((lease_row, epoch)) = crate::lease_store::lease_expiry_for_retire(store, &agent.project_id, &id, now)? {
            let lease_event_id = format!("leader.released:{}:{}", id, lease_row.version);
            let lease_key = format!("audit.obligation/{}", lease_event_id.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect::<String>());
            let lease_data = JsonValue::Object([
                ("agentId".to_string(), JsonValue::String(id.clone())),
                ("outboxKey".to_string(), JsonValue::String(lease_key.clone())),
                ("projectId".to_string(), JsonValue::String(agent.project_id.clone())),
                ("epoch".to_string(), JsonValue::Number(JsonNumber::Unsigned(epoch))),
                ("outcome".to_string(), JsonValue::String("released".into())),
            ].into());
            let lease_event = wefton_state_ports::audit::sanitize_audit_event(
                &request.actor, "leader.released", &JsonValue::String(format!("project:{}", agent.project_id)),
                &JsonValue::Null, &lease_data, &wefton_foundation::redact::held_value_registry(),
            )?;
            obligations.push(AuditObligation { key: lease_key, after_seq: 0, event: lease_event });
            changes.push(AuditedChange::Replace { collection: "leases".into(), record: lease_row });
        }
        attempt.write(store.commit_audited_at_head(&changes, &obligations))?;
        agent.status = crate::agent_registry::AgentStatus::Retired;
        agent.retired_at = Some(retired_at);
        agent.retired_by = Some(request.actor.clone());
        Ok(vec![RetireResult { agent, affected_refs: Vec::new(), warnings: Vec::new() }])
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetModelRequest {
    pub agent: String,
    pub model: Option<String>,
    pub route_default: bool,
    pub effort: Option<String>,
    pub actor: String,
    pub project_id: Option<String>,
}

/// A caller that is not even shaped like a principal (neither `human:<name>`
/// nor `agent:<id>`) has no right to anything: refuse before any lookup or
/// validation, so malformed requests answer the same `Forbidden`.
fn require_principal_shape(
    actor: &str,
    action: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if matches!(
        wefton_policy_rules::rbac::parse_principal(actor),
        wefton_policy_rules::rbac::Principal::Invalid
    ) {
        return Err(wefton_policy_rules::lead::leader_required(
            action, None, None,
        ));
    }
    Ok(())
}

/// Whether the actor passes without knowing any scope: only a person does.
fn is_person(actor: &str) -> bool {
    wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    })
}

/// Who may run `agent set-model`, asked before any lookup: a caller
/// without the right gets `Forbidden` whether the agent exists or not.
/// Both CLI handlers call this before resolving the agent;
/// `set_agent_model` repeats it for direct callers. `leader_id` is the
/// stated project's live lease holder; callers without a stated project
/// skip this and let `set_agent_model` ask after resolving the agent.
pub fn authorize_set_model(
    actor: &str,
    leader_id: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id,
    }) {
        return Ok(());
    }
    Err(wefton_policy_rules::lead::leader_required(
        "agent set-model",
        None,
        leader_id,
    ))
}

/// A stored effort level the new model does not offer, cleared by
/// `agent set-model` in the same write: the answer names it, what the
/// new model offers, and how to choose a level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearedEffort {
    pub old_effort: String,
    pub model: String,
    pub offered: Vec<String>,
}

/// What `agent set-model` changed, plus the cleared level, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct SetModelOutcome {
    pub agent: crate::agent_registry::AgentRecord,
    pub cleared_effort: Option<ClearedEffort>,
}

pub fn set_agent_model(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    request: &crate::agent_lifecycle::SetModelRequest,
) -> Result<crate::agent_registry::AgentRecord, wefton_foundation::core_error::WeftonError> {
    Ok(set_agent_model_outcome(lifecycle, request)?.agent)
}

/// Levels the new model offers, for the cleared-effort sentence: the
/// row's levels narrowed to what the launch takes, like the repairs.
fn cleared_offered(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    runtime: &str,
    requested: &str,
    resolved: Option<&str>,
) -> Vec<String> {
    use wefton_contracts::launch_answer::{self, CatalogRow};
    let Ok(policy) = lifecycle._models.spawn_model_policy() else {
        return Vec::new();
    };
    let catalog: Vec<CatalogRow> = policy
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    let space = launch_answer::preferred_namespace(&catalog, runtime);
    let rows: Vec<&CatalogRow> = catalog
        .iter()
        .filter(|row| row.namespace == space)
        .collect();
    let named = |want: &str| {
        rows.iter()
            .find(|row| row.model == want || row.cli_id.as_deref() == Some(want))
    };
    let row = named(requested)
        .or_else(|| resolved.and_then(named))
        .or_else(|| rows.first());
    let Some(row) = row.copied() else {
        return Vec::new();
    };
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(windows) {
        "windows"
    } else {
        "other"
    };
    let input = wefton_contracts::acp_live_facts::acp_input_for(
        os,
        runtime,
        None,
        &catalog,
        Some(row.model.as_str()),
    );
    launch_answer::launchable_efforts(runtime, os, &row.efforts, &input)
}

#[rustfmt::skip]
pub fn set_agent_model_outcome(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    request: &crate::agent_lifecycle::SetModelRequest,
) -> Result<SetModelOutcome, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::store::{AuditObligation, AuditedChange};
    let fail = |code, reason| spawn::error(code, reason, "model update refused");
    // One type for the choice: a blank half is refused, never stored.
    if let Err(choice) = wefton_contracts::choice::Choice::parse(
        request.model.as_deref(),
        request.effort.as_deref(),
    ) {
        return Err(spawn::error(
            ErrorCode::InvalidInput,
            choice.reason,
            choice.message,
        ));
    }
    require_principal_shape(&request.actor, "agent set-model")?;
    // Asked before any lookup when the project is stated; otherwise the
    // gate after resolving the agent asks with the agent's own project.
    // When the lookup itself fails without a stated project, the bare actor
    // is judged instead of leaking whether the id exists.
    let stated = request.project_id.as_deref().filter(|project| !project.is_empty());
    if let Some(project) = stated {
        use wefton_feature_ports::agents::AgentService;
        let holder = lifecycle._registry.current_leader(project).ok().flatten();
        authorize_set_model(&request.actor, holder.as_deref())?;
    }
    // An effort alone changes the effort of the model the agent has.
    let effort_only = !request.route_default && request.model.is_none() && request.effort.is_some();
    if !effort_only && request.route_default == request.model.is_some() {
        return Err(fail(ErrorCode::InvalidInput, "model_choice_required"));
    }
    let id = crate::agent_registry::resolve_agent_id(&lifecycle._registry, &request.agent, request.project_id.as_deref()).map_err(|error| {
        if stated.is_some() || is_person(&request.actor) { error } else {
            wefton_policy_rules::lead::leader_required("agent set-model", None, None)
        }
    })?;
    let located = crate::agent_registry::get_agent(&lifecycle._registry, &id).map_err(|error| {
        if error.code == ErrorCode::NotFound && stated.is_none() && !is_person(&request.actor) {
            return wefton_policy_rules::lead::leader_required("agent set-model", None, None);
        }
        error
    })?;
    if request.project_id.as_ref().is_some_and(|project| project != &located.project_id) { return Err(fail(ErrorCode::NotFound, "agent_not_found")); }
    let store = lifecycle._state.project_store(&located.project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        // The leader that holds the project's live lease changes models like a
        // person; anybody else is told who the leader is and how to ask.
        {
            use wefton_feature_ports::agents::AgentService;
            let holder = lifecycle._registry.current_leader(&located.project_id).ok().flatten();
            if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor: &request.actor,
                leader_id: holder.as_deref(),
            }) {
                return Err(wefton_policy_rules::lead::leader_required(
                    "agent set-model",
                    Some(&located.project_id),
                    holder.as_deref(),
                ));
            }
        }
        let mut row = store.get("agents", &id)?.ok_or_else(|| fail(ErrorCode::NotFound, "agent_not_found"))?;
        let agent = crate::agent_registry::decode_agent(&row).ok_or_else(|| fail(ErrorCode::IntegrityFailure, "agent_record_invalid"))?;
        if agent.status == crate::agent_registry::AgentStatus::Retired {
            return Err(fail(ErrorCode::InvalidTransition, "agent_retired"));
        }
        let effective_effort = wefton_feature_ports::launch_plan::in_order(request.effort.as_deref(), agent.effort.as_deref(), None, None).map(|(effort, _)| effort);
        let validate_effort = if request.route_default { request.effort.as_deref() } else { effective_effort };
        let origin = if effort_only { wefton_contracts::launch_answer::ModelOrigin::Stored } else { wefton_contracts::launch_answer::ModelOrigin::Typed };
        let check = |effort: Option<&str>| spawn_parts::model_for_origin(lifecycle, &agent.runtime_plugin_id, &agent.role, wefton_feature_ports::launch_plan::in_order(request.model.as_deref(), agent.model_id.as_deref().filter(|_| effort_only), None, None).map(|(model, _)| model), effort, Some(&id), Some(origin));
        // Route default means nobody chose: the model and the level are both
        // cleared in this one write, so no stale level can strand the seat
        // and no printed command repeats itself. An explicitly named
        // `--effort` is still the caller's choice and validates as before.
        let route_clears = request.route_default && request.effort.is_none();
        // A new model without a new effort keeps the stored level when the
        // row offers it; when the row does not, the level is cleared in the
        // same write and the answer says so, instead of refusing on a level
        // the leader never named. A level named with `--effort` still
        // refuses as before.
        let clears_stored = !effort_only && !request.route_default && request.model.is_some() && request.effort.is_none();
        let effort_refused = |refused: &wefton_foundation::core_error::WeftonError| matches!(refused.details.get("reason"), Some(JsonValue::String(reason)) if reason.starts_with("effort_"));
        let (model, filled_effort, cleared_effort) = if route_clears {
            (None, None, None)
        } else {
            match check(validate_effort) {
                Ok(checked) => (checked.model, checked.effort, None),
                Err(refused) if clears_stored && agent.effort.is_some() && effort_refused(&refused) => {
                    let model = check(None)?.model;
                    let old = agent.effort.clone().unwrap_or_default();
                    let asked = request.model.clone().unwrap_or_default();
                    let offered = cleared_offered(lifecycle, &agent.runtime_plugin_id, &asked, model.as_deref());
                    (model, None, Some(ClearedEffort { old_effort: old, model: asked, offered }))
                }
                Err(refused) => return Err(refused),
            }
        };
        row.fields.insert("modelId".into(), model.clone().map_or(JsonValue::Null, JsonValue::String));
        if !effort_only {
            row.fields.remove("retiredModelId");
            row.fields.remove(wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD);
            row.fields.remove(wefton_state_ports::stall_zero::MODEL_RETIREMENT_LIST);
        }
        wefton_state_ports::stall_zero::stamp_model_repair(&mut row, lifecycle._clock.now());
        // A cleared level stores nothing: the next turn takes the launch
        // default. `--route-default` clears the stored level for the same
        // reason instead of pinning it.
        match (&request.effort, filled_effort) {
            (Some(effort), _) => { row.fields.insert("effort".into(), JsonValue::String(effort.clone())); }
            (None, Some(filled)) if cleared_effort.is_none() => { row.fields.insert("effort".into(), JsonValue::String(filled)); }
            (None, Some(_)) => { row.fields.insert("effort".into(), JsonValue::Null); }
            (None, None) if cleared_effort.is_some() || route_clears => { row.fields.insert("effort".into(), JsonValue::Null); }
            (None, None) => {}
        }
        let mut selection = match row.fields.get("modelSelection") { Some(JsonValue::Object(value)) => value.clone(), _ => return Err(fail(ErrorCode::IntegrityFailure, "agent_record_invalid")) };
        if !effort_only {
            selection.insert("model".into(), JsonValue::String(if request.route_default { "route" } else { "explicit" }.into()));
        }
        if request.effort.is_some() { selection.insert("effort".into(), JsonValue::String("explicit".into())); }
        else if route_clears { selection.insert("effort".into(), JsonValue::String("route".into())); }
        row.fields.insert("modelSelection".into(), JsonValue::Object(selection));
        // The choice record says what the agent runs now, not what it was spawned with.
        let (model_now, effort_now) = (row.fields.get("modelId").cloned().unwrap_or(JsonValue::Null), row.fields.get("effort").cloned().unwrap_or(JsonValue::Null));
        if let Some(JsonValue::Object(record)) = row.fields.get_mut("choiceRecord") {
            if record.get("model") != Some(&model_now) { record.remove("cliId"); record.remove("tier"); }
            record.insert("model".into(), model_now);
            record.insert("effort".into(), effort_now);
            record.insert("reason".into(), JsonValue::String("changed by agent set-model".into()));
        }
        let event_id = format!("model:{}:{}", id, row.version);
        let key = format!("audit.obligation/{}", event_id.bytes().map(|byte| format!("{byte:02x}")).collect::<String>());
        let mut data = std::collections::BTreeMap::from([("outboxKey".into(), JsonValue::String(key.clone()))]);
        data.insert("oldModel".into(), agent.model_id.clone().map_or(JsonValue::Null, JsonValue::String));
        data.insert("newModel".into(), model.clone().map_or(JsonValue::Null, JsonValue::String));
        if let Some(cleared) = &cleared_effort {
            data.insert("clearedEffort".into(), JsonValue::String(cleared.old_effort.clone()));
        }
        let event = wefton_state_ports::audit::sanitize_audit_event(&request.actor, "agent.set_model", &JsonValue::String(format!("agent:{id}")), &JsonValue::String(located.project_id.clone()), &JsonValue::Object(data), &wefton_foundation::redact::held_value_registry())?;
        let result = crate::agent_registry::decode_agent(&row).ok_or_else(|| fail(ErrorCode::IntegrityFailure, "agent_record_invalid"))?;
        let row_version = row.version;
        let mut changes = vec![AuditedChange::Replace { collection: "agents".into(), record: row }];
        // A cleared level surprises the seat's owner: when somebody else's
        // change cleared it, the project's leader gets one message naming
        // the old model, the new model and the level that went. The
        // leader's own change needs no message. Same commit, same rollback.
        if let Some(cleared) = &cleared_effort {
            use wefton_feature_ports::agents::AgentService;
            let holder = lifecycle._registry.current_leader(&located.project_id).ok().flatten();
            if let Some(lead) = holder.filter(|lead| request.actor != format!("agent:{lead}")) {
                let project = located.project_id.clone();
                let mut seq = 0u64;
                for record in store.list("messages", &|record| record.fields.get("project_id") == Some(&JsonValue::String(project.clone())))? {
                    seq = seq.max(wefton_messages::msg_send::message_sequence(&record));
                }
                let counter = store.get("message-sequences", &project)?;
                if let Some(counter) = &counter {
                    seq = seq.max(wefton_messages::msg_send::message_sequence(counter));
                }
                let seq = seq.checked_add(1).ok_or_else(|| fail(ErrorCode::IntegrityFailure, "message_sequence_overflow"))?;
                changes.push(if let Some(mut record) = counter {
                    record.fields.insert("seq".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)));
                    AuditedChange::Replace { collection: "message-sequences".into(), record }
                } else {
                    AuditedChange::Insert { collection: "message-sequences".into(), record: wefton_state_ports::store::InsertRecord { id: project.clone(), fields: std::collections::BTreeMap::from([("seq".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)))]) } }
                });
                let at = wefton_messages::msg_send::message_time::format_time(lifecycle._clock.now()).ok_or_else(|| fail(ErrorCode::IntegrityFailure, "clock_unavailable"))?;
                let old_shown = agent.model_id.as_deref().unwrap_or("route default");
                let new_shown = model.as_deref().unwrap_or("route default");
                let notice = wefton_contracts::proto_envelope::create_envelope(wefton_contracts::proto_envelope::EnvelopeInput {
                    project_id: project.clone(),
                    from: request.actor.clone(),
                    to: lead.clone(),
                    message_type: wefton_contracts::proto_vocab::MessageType::Info,
                    task_id: None,
                    body: std::collections::BTreeMap::from([
                        ("kind".into(), JsonValue::String("model_effort_cleared".into())),
                        ("text".into(), JsonValue::String(format!("The model of {id} was changed from {old_shown} to {new_shown} by {}; its level {} is not offered by {new_shown} and was cleared. / {id} 的模型由 {} 從 {old_shown} 改為 {new_shown}；effort {} 不受 {new_shown} 支援，已清除。", request.actor, cleared.old_effort, request.actor, cleared.old_effort))),
                    ]),
                    idempotency_key: format!("set-model-cleared:{id}:{row_version}"),
                    message_id: None,
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: Some(false),
                    context_policy: None,
                })?;
                changes.push(AuditedChange::Insert { collection: "messages".into(), record: wefton_state_ports::store::InsertRecord { id: notice.message_id.clone(), fields: wefton_messages::msg_send::message_fields(&notice, seq, &at) } });
            }
        }
        attempt.write(store.commit_audited_at_head(&changes, &[AuditObligation { key, after_seq: 0, event }]))?;
        Ok(SetModelOutcome { agent: result, cleared_effort })
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentHealth {
    pub was_paused: bool,
    pub agent_id: String,
    pub escalated: Vec<wefton_foundation::core_error::JsonValue>,
    pub paused: bool,
    pub consecutive_failures: u32,
    pub last_failure: Option<wefton_foundation::core_error::JsonValue>,
}

#[rustfmt::skip]
pub fn resume_agent(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    agent: &str,
    actor: &str,
    project_id: Option<&str>,
) -> Result<crate::agent_lifecycle::AgentHealth, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::{AuditObligation, AuditedChange};
    require_principal_shape(actor, "agent resume")?;
    // A stated project judges before any lookup. Without one, resolve first
    // and judge the located project — and when the lookup itself fails,
    // judge the bare actor instead of leaking whether the id exists.
    let stated = project_id.filter(|project| !project.is_empty());
    if let Some(project) = stated {
        use wefton_feature_ports::agents::AgentService;
        let holder = lifecycle._registry.current_leader(project).ok().flatten();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(wefton_policy_rules::lead::leader_required(
                "agent resume",
                Some(project),
                holder.as_deref(),
            ));
        }
    }
    let id = crate::agent_registry::resolve_agent_id(&lifecycle._registry, agent, project_id).map_err(|error| {
        if stated.is_some() || is_person(actor) { error } else {
            wefton_policy_rules::lead::leader_required("agent resume", None, None)
        }
    })?;
    let record = crate::agent_registry::get_agent(&lifecycle._registry, &id).map_err(|error| {
        if error.code == ErrorCode::NotFound && stated.is_none() && !is_person(actor) {
            return wefton_policy_rules::lead::leader_required("agent resume", None, None);
        }
        error
    })?;
    if project_id.is_some_and(|project| project != record.project_id) { return Err(spawn::error(ErrorCode::NotFound, "agent_not_found", "agent not found")); }
    let store = lifecycle._state.project_store(&record.project_id)?;
    let _admission = store.begin_host_work(wefton_state_ports::host_work::WorkKind::Turn, &id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        // The leader that holds the project's live lease resumes like a person;
        // anybody else is told who the leader is and how to ask.
        {
            use wefton_feature_ports::agents::AgentService;
            let holder = lifecycle._registry.current_leader(&record.project_id).ok().flatten();
            if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor,
                leader_id: holder.as_deref(),
            }) {
                return Err(wefton_policy_rules::lead::leader_required(
                    "agent resume",
                    Some(&record.project_id),
                    holder.as_deref(),
                ));
            }
        }
        if record.status == crate::agent_registry::AgentStatus::Retired {
            return Err(spawn::error(ErrorCode::InvalidTransition, "agent_retired", "retired agent cannot resume"));
        }
        let mut row = store.get("agents", &id)?.ok_or_else(|| spawn::error(ErrorCode::NotFound, "agent_not_found", "agent not found"))?;
        let current = crate::agent_registry::decode_agent(&row).ok_or_else(|| spawn::error(ErrorCode::IntegrityFailure, "agent_record_invalid", "invalid agent"))?;
        if current.status == crate::agent_registry::AgentStatus::Retired {
            return Err(spawn::error(ErrorCode::InvalidTransition, "agent_retired", "retired agent cannot resume"));
        }
        let escalated = match row.fields.get("escalated") { Some(JsonValue::Array(values)) => values.clone(), _ => Vec::new() };
        let last_failure = row.fields.get("lastFailure").filter(|value| **value != JsonValue::Null).cloned();
        let was_paused = row.fields.get("paused") == Some(&JsonValue::Bool(true));
        row.fields.insert("paused".into(), JsonValue::Bool(false));
        row.fields.insert("consecutiveFailures".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
        wefton_state_ports::stall_zero::stamp_model_repair(&mut row, lifecycle._clock.now());
        let event_id = format!("resume:{}:{}", id, row.version);
        let key = format!("audit.obligation/{}", event_id.bytes().map(|byte| format!("{byte:02x}")).collect::<String>());
        let event = wefton_state_ports::audit::sanitize_audit_event(actor, "agent.resume", &JsonValue::String(format!("agent:{id}")), &JsonValue::String(record.project_id.clone()), &JsonValue::Object([("outboxKey".into(), JsonValue::String(key.clone()))].into()), &wefton_foundation::redact::held_value_registry())?;
        let change = AuditedChange::Replace { collection: "agents".into(), record: row };
        attempt.write(store.commit_audited_at_head(&[change], &[AuditObligation { key, after_seq: 0, event }]))?;
        Ok(AgentHealth { was_paused, agent_id: id.clone(), escalated, paused: false, consecutive_failures: 0, last_failure })
    })
}

#[cfg(test)]
mod joinreads_tests {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };

    struct ReviewReadsFail<'a>(&'a dyn StorePort);

    fn injected() -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: "injected review read failure".to_string(),
            details: Default::default(),
        }
    }

    impl StorePort for ReviewReadsFail<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            if collection == "review-records" {
                return Err(injected());
            }
            self.0.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.0.list(collection, predicate)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.0.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.0.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.0.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.0
                .archive_and_prune(collection, archive, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            self.0.acquire_file_lock(lock_file, options)
        }
    }

    // Retiring a seat whose held review cannot be read
    // fails closed with the unverifiable reason, never by blocking
    // on a review that may already be settled.
    #[test]
    fn joinreads_retire_with_unreadable_review_fails_closed() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "tasks",
            StoredRecord {
                id: "task_hold".into(),
                version: 1,
                fields: [
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("reviewerAgentId".into(), JsonValue::String("seat-1".into())),
                    (
                        "reviewRequestMessageId".into(),
                        JsonValue::String("msg-1".into()),
                    ),
                ]
                .into(),
            },
        );
        let failing = ReviewReadsFail(&store);
        let error = super::open_tasks_of(&failing, "project_hold", "seat-1")
            .expect_err("an unreadable held review must fail closed");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("seat_review_unverifiable".into())),
            "{error:?}"
        );
        assert!(
            error.message.contains("cannot verify"),
            "the refusal says what it cannot verify: {}",
            error.message
        );
    }
}
