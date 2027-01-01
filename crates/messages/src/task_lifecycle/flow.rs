use super::*;
use std::time::UNIX_EPOCH;
use wefton_contracts::stall_zero::TurnOutcomeV1;
pub(super) fn validate_create_request(request: &TaskCreateRequest) -> Result<(), WeftonError> {
    if request
        .tier
        .as_deref()
        .is_some_and(|tier| wefton_contracts::dispatch_directives::tier_level(tier).is_none())
    {
        return Err(invalid(
            "--tier must be T0, T1, T2 or T3 / --tier 須為 T0、T1、T2 或 T3",
        ));
    }
    if request.actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    if let Some(meta) = &request.meta {
        check_names(&meta.checks)?;
    }
    if request.description.trim().is_empty() {
        return Err(invalid("description must be a non-empty string"));
    }
    wefton_task_rules::brief_cap::validate_brief_text(&request.description)?;
    if request.description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(invalid(&format!(
            "description must be at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    if request.acceptance_criteria.is_empty()
        || request.acceptance_criteria.len() > MAX_CRITERIA
        || request
            .acceptance_criteria
            .iter()
            .any(|c| c.trim().is_empty() || c.chars().count() > MAX_CRITERION_CHARS)
    {
        return Err(invalid(&format!(
            "acceptanceCriteria must be 1 to {MAX_CRITERIA} non-empty strings of at most {MAX_CRITERION_CHARS} characters"
        )));
    }
    if request.dependencies.len() > MAX_DEPENDENCIES
        || !request.dependencies.iter().all(|dep| is_task_id(dep))
    {
        return Err(invalid(&format!(
            "dependencies must be at most {MAX_DEPENDENCIES} task ids"
        )));
    }
    let mut seen = BTreeMap::new();
    for dep in &request.dependencies {
        if seen.insert(dep.clone(), ()).is_some() {
            return Err(invalid("dependencies must not repeat"));
        }
    }
    if request
        .assignee_agent_id
        .as_deref()
        .is_some_and(|a| a.trim().is_empty())
    {
        return Err(invalid("assigneeAgentId must be a non-empty string"));
    }
    Ok(())
}
pub(super) fn validate_upstreams(
    tasks: &TaskLifecycle,
    project_id: &str,
    dependencies: &[String],
) -> Result<(), WeftonError> {
    for dep in dependencies {
        if !tasks
            ._state
            .store()
            .get(TASKS, dep)?
            .is_some_and(|row| field_is(&row, "projectId", project_id))
        {
            return Err(refuse_detail(
                ErrorCode::NotFound,
                "dependency task not found in project".into(),
                "dependencyId",
                JsonValue::String(dep.clone()),
            ));
        }
    }
    Ok(())
}

/// A new task is a new node. The circle check still walks the project's
/// current edges plus the edges this create would add, so a planted circle
/// and a self-edge are both refused before the row is written.
fn refuse_dependency_cycle(
    tasks: &TaskLifecycle,
    project_id: &str,
    new_id: &str,
    dependencies: &[String],
) -> Result<(), WeftonError> {
    let wefton_state_ports::store::Bounded::Complete(stored) = tasks._state.store().list_bounded(
        TASKS,
        &|record| field_is(record, "projectId", project_id),
        10_000,
        100_000,
    )?
    else {
        return Err(invalid("task dependency graph scan limit"));
    };
    let mut edges = Vec::new();
    for record in &stored {
        let task = decode_record(record)?;
        for upstream in &task.dependencies {
            edges.push(wefton_task_rules::task_dag::DependencyEdge {
                upstream: upstream.clone(),
                downstream: task.id.clone(),
            });
        }
    }
    for upstream in dependencies {
        edges.push(wefton_task_rules::task_dag::DependencyEdge {
            upstream: upstream.clone(),
            downstream: new_id.to_string(),
        });
    }
    wefton_task_rules::task_dag::assert_acyclic(&edges)
}
fn validate_lock_project_id(project_id: &str) -> Result<(), WeftonError> {
    if project_id.contains('\0') {
        return Err(invalid("project id must not contain NUL"));
    }
    Ok(())
}
pub(super) fn project_lock(
    tasks: &TaskLifecycle,
    project_id: &str,
) -> Result<wefton_state_ports::store::project_lock::ProjectLock, WeftonError> {
    validate_lock_project_id(project_id)?;
    if project_id.contains(['/', '\\']) {
        return Err(invalid("project id must not contain path separators"));
    }
    wefton_state_ports::store::project_lock::ProjectLock::acquire(tasks._state.store(), project_id)
}
pub(super) fn audit_task_details(
    tasks: &TaskLifecycle,
    actor: &str,
    action: &str,
    task: &TaskRecord,
    data: &JsonValue,
) -> Result<(), WeftonError> {
    let event = task_event(actor, action, task, data)?;
    tasks._state.audit().append(&event, &mut |_| {})?;
    Ok(())
}
fn task_event(
    actor: &str,
    action: &str,
    task: &TaskRecord,
    data: &JsonValue,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let mut scope = BTreeMap::new();
    scope.insert(
        "projectId".to_string(),
        JsonValue::String(task.project_id.clone()),
    );
    scope.insert("taskId".to_string(), JsonValue::String(task.id.clone()));
    wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &JsonValue::Object(scope),
        &JsonValue::Null,
        data,
        &wefton_foundation::redact::held_value_registry(),
    )
}
/// The audit's `writtenLabel`: the label as written (blanks too),
/// through the same redaction as the reply and capped at the label length
/// limit. `None` (including an exact id, which carries no label) leaves no
/// audit key. Every report kind — COMPLETE, PARTIAL and BLOCKED — funnels
/// through here, so no audit path reads the label back out of reply or
/// summary text.
pub(super) fn insert_written_label(
    data: &mut BTreeMap<String, JsonValue>,
    written_label: Option<&str>,
) {
    const LABEL_LIMIT: usize = 128;
    let Some(label) = written_label else {
        return;
    };
    let clean = wefton_foundation::redact::scrub_secrets(
        label,
        &wefton_foundation::redact::held_value_registry(),
    );
    let kept: String = clean.chars().take(LABEL_LIMIT).collect();
    if !kept.is_empty() {
        data.insert("writtenLabel".into(), JsonValue::String(kept));
    }
}

pub(super) fn task_audit(
    actor: &str,
    action: &str,
    task: &TaskRecord,
    data: &JsonValue,
    written_label: Option<&str>,
) -> Result<wefton_state_ports::store::AuditObligation, WeftonError> {
    let identity = format!("{action}:{}:{}", task.id, task.report_revision);
    let key = format!(
        "audit.obligation/{}",
        identity
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut payload = match data {
        JsonValue::Object(data) => data.clone(),
        _ => BTreeMap::new(),
    };
    insert_written_label(&mut payload, written_label);
    payload.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let event = task_event(actor, action, task, &JsonValue::Object(payload))?;
    Ok(wefton_state_ports::store::AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}
pub(super) fn audit_task(
    tasks: &TaskLifecycle,
    actor: &str,
    action: &str,
    task: &TaskRecord,
    written_label: Option<&str>,
) -> Result<(), WeftonError> {
    let mut data = BTreeMap::new();
    insert_written_label(&mut data, written_label);
    audit_task_details(tasks, actor, action, task, &JsonValue::Object(data))
}
pub(super) fn initial_state(
    tasks: &TaskLifecycle,
    project: &str,
    dependencies: &[String],
    has_assignee: bool,
) -> Result<TaskState, WeftonError> {
    let decision = dependency_decision(
        tasks.machine_store(),
        wefton_state_ports::store::RecordReader::Store(tasks._state.store()),
        project,
        dependencies,
    )?;
    Ok(if !decision.can_start() || !dependencies.is_empty() {
        TaskState::Pending
    } else if has_assignee {
        TaskState::Assigned
    } else {
        TaskState::Ready
    })
}

pub(super) fn insert_task(
    tasks: &TaskLifecycle,
    request: &TaskCreateRequest,
    origin: &str,
    due: Option<(i64, i64)>,
    create_due_flag: Option<&str>,
) -> Result<TaskRecord, WeftonError> {
    let state = initial_state(
        tasks,
        &request.project_id,
        &request.dependencies,
        request.assignee_agent_id.is_some(),
    )?;
    let base_tip = if state == TaskState::Pending {
        None
    } else {
        creation_base_tip(
            tasks,
            &request.project_id,
            request.assignee_agent_id.as_deref(),
            None,
        )?
    };
    let mut fields = encode_new(
        request,
        &state,
        None,
        tasks._clock.now(),
        base_tip.as_deref(),
        origin,
    )?;
    if let Some((due, now)) = due {
        wefton_state_ports::reminders::set_due(&mut fields, due, now);
    }
    if origin == "create" && request.directive_source.is_some() {
        fields.insert("createDueFlag".into(), due_flag_identity(create_due_flag));
    }
    // The task records the chosen mod when it starts and keeps that content
    // to its end, even after another mod is chosen later.
    fields.insert("mod".into(), request_mod_snapshot(request)?);
    let id = new_task_id()?;
    refuse_dependency_cycle(tasks, &request.project_id, &id, &request.dependencies)?;
    use wefton_state_ports::store::{AuditedChange, InsertRecord};
    let store = tasks._state.store();
    let row = StoredRecord {
        id,
        fields,
        version: 1,
    };
    let task = decode_record(&row)?;
    let data = creation_details(&task);
    let record = InsertRecord {
        id: row.id,
        fields: row.fields,
    };
    if store
        .protected_audit_batches()
        .is_some_and(|b| b.has_bound_log())
    {
        let audit = task_audit(&request.actor, "task.create", &task, &data, None)?;
        crate::project_scope::acknowledge(
            store
                .commit_audited_at_head(
                    &[AuditedChange::Insert {
                        collection: TASKS.into(),
                        record,
                    }],
                    &[audit],
                )
                .map(drop),
        )?;
    } else {
        // Standalone ports with a separate audit sink have no bound log.
        store.insert(TASKS, &record)?;
        audit_task_details(tasks, &request.actor, "task.create", &task, &data)?;
    }
    Ok(task)
}
/// Reads the snapshot a new task records from the global projects store:
/// the project's choice, or the built-in default when none was chosen yet.
/// A malformed choice is refused instead of silently replaced.
pub fn project_mod_snapshot(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<JsonValue, WeftonError> {
    let stored =
        store
            .get("projects", project_id)?
            .and_then(|record| match record.fields.get("policy") {
                Some(JsonValue::Object(policy)) => policy.get("mod").cloned(),
                _ => None,
            });
    match stored {
        None => Ok(wefton_mods::core::builtin_selection().to_json()),
        Some(value) => match wefton_mods::ModSelection::from_json(&value) {
            Some(_) => Ok(value),
            None => Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "the project's chosen mod is malformed / 專案選擇的 mod 已損壞".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("task_mod_invalid".into()),
                )]
                .into(),
            }),
        },
    }
}

/// The mod snapshot a new task records: the caller's choice, or the
/// built-in default. Callers read the choice where they hold the global
/// store; a malformed choice refuses the task instead of silently
/// recording the built-in mod.
fn request_mod_snapshot(request: &TaskCreateRequest) -> Result<JsonValue, WeftonError> {
    match &request.mod_snapshot {
        None => Ok(wefton_mods::core::builtin_selection().to_json()),
        Some(value) => match wefton_mods::ModSelection::from_json(value) {
            Some(_) => Ok(value.clone()),
            None => Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "the project's chosen mod is malformed / 專案選擇的 mod 已損壞".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("task_mod_invalid".into()),
                )]
                .into(),
            }),
        },
    }
}

fn creation_details(task: &TaskRecord) -> JsonValue {
    JsonValue::Object(
        [
            (
                "briefSha256".into(),
                task.brief_sha256
                    .clone()
                    .map_or(JsonValue::Null, JsonValue::String),
            ),
            (
                "briefOrigin".into(),
                JsonValue::String(task.brief_origin.clone()),
            ),
            (
                "requestId".into(),
                task.create_request_id
                    .clone()
                    .map_or(JsonValue::Null, JsonValue::String),
            ),
        ]
        .into(),
    )
}

fn resolve_due(
    tasks: &TaskLifecycle,
    brief: &str,
    flag: Option<&str>,
) -> Result<Option<(i64, i64)>, WeftonError> {
    let brief = wefton_task_rules::brief_cap::brief_due(brief)?;
    let Some(when) = flag.or(brief) else {
        return Ok(None);
    };
    let now = wefton_foundation::deadline::unix_ms(tasks._clock.now())
        .ok_or_else(|| invalid("clock time is out of range"))?;
    let due = wefton_foundation::deadline::parse(when, now)?;
    if flag.is_some()
        && let Some(brief) = brief
        && wefton_foundation::deadline::parse(brief, now)? != due
    {
        return Err(refuse_detail(
            ErrorCode::InvalidInput,
            "--due and the brief name different times. / --due 與簡報指定的到期時間不同。".into(),
            "reason",
            JsonValue::String("task_due_conflict".into()),
        ));
    }
    Ok(Some((due, now)))
}

fn due_flag_identity(flag: Option<&str>) -> JsonValue {
    flag.map_or(JsonValue::Null, |value| {
        JsonValue::String(value.trim().into())
    })
}

pub fn set_due(
    tasks: &TaskLifecycle,
    project: &str,
    actor: &str,
    task_id: &str,
    when: &str,
) -> Result<wefton_state_ports::store::StoredRecord, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let _lock = project_lock(tasks, project)?;
    require_leader_or_human(tasks, project, actor, "task.set-due")?;
    let store = tasks._state.store();
    let mut row = load_stored(tasks, task_id)?;
    if !field_is(&row, "projectId", project) {
        return Err(invalid(
            "task belongs to another project / 任務屬於其他專案",
        ));
    }
    if !wefton_state_ports::reminders::task_open(&row.fields) {
        return Err(refuse_detail(
            ErrorCode::Conflict,
            format!(
                "Task {task_id} is closed and cannot receive deadline reminders. / 任務 {task_id} 已關閉，無法接收到期提醒。"
            ),
            "reason",
            JsonValue::String("task_due_closed".into()),
        ));
    }
    let now = wefton_foundation::deadline::unix_ms(tasks._clock.now())
        .ok_or_else(|| invalid("clock time is out of range"))?;
    let due = wefton_foundation::deadline::parse(when, now)?;
    if wefton_state_ports::reminders::set_due(&mut row.fields, due, now) {
        let mut changes = vec![AuditedChange::Replace {
            collection: TASKS.into(),
            record: row,
        }];
        if let Some(clear) =
            wefton_state_ports::reminders::clear_due_notices(store, project, TASKS, task_id)?
        {
            changes.push(clear);
        }
        store.commit_batch(&changes)?;
        row = load_stored(tasks, task_id)?;
    }
    Ok(row)
}

/// Create an unassigned task from the original file bytes. The directive identity
/// is scoped to the project and checked under the same lock as insertion.
#[allow(clippy::too_many_arguments)]
pub fn create_brief_task(
    tasks: &TaskLifecycle,
    project: &str,
    actor: &str,
    bytes: &[u8],
    dependencies: Vec<String>,
    request_id: Option<&str>,
    batch_line: bool,
    tier: Option<&str>,
    mod_snapshot: Option<JsonValue>,
    due_flag: Option<&str>,
) -> Result<DirectiveTaskResult, WeftonError> {
    validate_lock_project_id(project)?;
    let brief = parse_task_brief(bytes)?;
    let due = resolve_due(tasks, brief.text, due_flag)?;
    if request_id.is_some_and(|id| id.trim().is_empty() || id.contains(char::is_control)) {
        return Err(refuse_detail(
            ErrorCode::InvalidInput,
            "Invalid task request id / 任務請求編號無效".into(),
            "reason",
            JsonValue::String("task_request_id_invalid".into()),
        ));
    }
    let request = TaskCreateRequest {
        tier: tier.map(str::to_owned),
        project_id: project.into(),
        actor: actor.into(),
        description: brief.text.into(),
        acceptance_criteria: brief.acceptance.into_iter().map(str::to_owned).collect(),
        dependencies,
        assignee_agent_id: None,
        directive_source: request_id.map(|id| DirectiveSource {
            source_id: format!("create:{id}"),
            index: 0,
        }),
        meta: None,
        hops_max: None,
        mod_snapshot,
    };
    validate_create_request(&request)?;
    require_leader_or_human(tasks, project, actor, "task.create")?;
    let _lock = project_lock(tasks, project)?;
    if let Some(id) = request_id {
        let wefton_state_ports::store::Bounded::Complete(rows) =
            tasks._state.store().list_bounded(
                TASKS,
                &|row| field_is(row, "projectId", project) && field_is(row, "createRequestId", id),
                1,
                100_000,
            )?
        else {
            return Err(invalid(
                "task request id lookup limit / 任務請求編號查詢超過上限",
            ));
        };
        if let Some(row) = rows.first() {
            let task = decode_record(row)?;
            if task.brief_sha256.as_ref() != Some(&brief.sha256)
                || task.description != brief.text
                || task.directive_source != request.directive_source
                || tier.is_some_and(|tier| !field_is(row, "tier", tier))
                || row.fields.get("createDueFlag") != Some(&due_flag_identity(due_flag))
            {
                return Err(refuse_detail(
                    ErrorCode::Conflict,
                    format!(
                        "request id {id} already created a task with a different brief, tier, or due flag / 請求編號 {id} 已用不同的簡報、等級或到期旗標建立過任務"
                    ),
                    "reason",
                    JsonValue::String("task_request_id_reused".into()),
                ));
            }
            // Order is immaterial. A waiver removes its edge, so never
            // promise that a retry will wait on an absent predecessor.
            if task.dependencies.len() != request.dependencies.len()
                || request
                    .dependencies
                    .iter()
                    .any(|dep| !task.dependencies.contains(dep))
            {
                return Err(refuse_detail(
                    ErrorCode::Conflict,
                    format!(
                        "Request id {id} belongs to task {task_id}, whose current dependencies differ. Check that task before retrying, especially after a waiver. / 請求編號 {id} 屬於任務 {task_id}，目前相依任務不同。請先確認該任務，尤其是已豁免前置任務時。",
                        task_id = task.id,
                    ),
                    "reason",
                    JsonValue::String("task_request_id_reused".into()),
                ));
            }
            // This is a read-only receipt. The create itself already owns
            // its obligation, including when delivery is still pending.
            audit_task_details(
                tasks,
                actor,
                "task.create.replayed",
                &task,
                &creation_details(&task),
            )?;
            return Ok(DirectiveTaskResult {
                created: false,
                task,
            });
        }
    }
    // Creating the same brief twice makes twins: a bare re-run is refused
    // while an open task of this project already carries this brief, naming
    // the task to use instead. Deliberate twins stay possible: a child that
    // shares its parent's brief (--depends-on), an explicit fresh
    // --request-id, and any re-run of a closed brief pass through. Lines of
    // a batch are meant: each line is its own command, so two equal briefs
    // make two tasks.
    if request_id.is_none() && request.dependencies.is_empty() && !batch_line {
        let rows = tasks
            ._state
            .store()
            .list(TASKS, &|row| field_is(row, "projectId", project))?;
        for row in &rows {
            let task = decode_record(row)?;
            if task.brief_sha256.as_ref() == Some(&brief.sha256)
                && task.description == brief.text
                && !matches!(
                    task.state,
                    TaskState::Done | TaskState::Failed | TaskState::Cancelled
                )
            {
                return Err(refuse_detail(
                    ErrorCode::Conflict,
                    format!(
                        "task {} already carries this brief; use it, or pass --request-id <new> for another / 任務 {} 已有此簡報；請使用它，或以 --request-id <新編號> 另建一個",
                        task.id, task.id
                    ),
                    "reason",
                    JsonValue::String("task_duplicate_brief".into()),
                ));
            }
        }
    }
    validate_upstreams(tasks, project, &request.dependencies)?;
    Ok(DirectiveTaskResult {
        created: true,
        task: insert_task(tasks, &request, "create", due, due_flag)?,
    })
}

pub(super) fn create_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _request: &crate::task_lifecycle::TaskCreateRequest,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    validate_lock_project_id(&_request.project_id)?;
    validate_create_request(_request)?;
    require_leader_or_human(_tasks, &_request.project_id, &_request.actor, "task.create")?;
    if let Some(assignee) = &_request.assignee_agent_id {
        require_holder(_tasks, &_request.project_id, assignee)?;
    }
    let _lock = project_lock(_tasks, &_request.project_id)?;
    validate_upstreams(_tasks, &_request.project_id, &_request.dependencies)?;
    insert_task(_tasks, _request, "legacy", None, None)
}
pub(super) fn create_task_for_directive(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _request: &crate::task_lifecycle::TaskCreateRequest,
    origin: &str,
) -> Result<crate::task_lifecycle::DirectiveTaskResult, wefton_foundation::core_error::WeftonError>
{
    let source = match &_request.directive_source {
        Some(source) => source.clone(),
        None => return Err(invalid("directiveSource needs sourceId and index")),
    };
    validate_lock_project_id(&_request.project_id)?;
    validate_create_request(_request)?;
    require_leader_or_human(_tasks, &_request.project_id, &_request.actor, "task.create")?;
    if let Some(assignee) = &_request.assignee_agent_id {
        require_holder(_tasks, &_request.project_id, assignee)?;
    }
    let _lock = project_lock(_tasks, &_request.project_id)?;
    let stored = _tasks._state.store().list(TASKS, &|record| {
        field_is(record, "projectId", &_request.project_id)
    })?;
    let mut owned: Vec<TaskRecord> = Vec::with_capacity(stored.len());
    for record in &stored {
        owned.push(decode_record(record)?);
    }
    if let Some(linked) = owned.iter().find(|task| {
        task.directive_source
            .as_ref()
            .is_some_and(|link| link.source_id == source.source_id && link.index == source.index)
    }) {
        return Ok(DirectiveTaskResult {
            created: false,
            task: linked.clone(),
        });
    }
    if _request.assignee_agent_id.is_some()
        && let Some(open) = owned.iter().find(|task| {
            task.assignee == _request.assignee_agent_id
                && matches!(task.state, TaskState::Assigned | TaskState::InProgress)
        })
    {
        return Ok(DirectiveTaskResult {
            created: false,
            task: open.clone(),
        });
    }
    validate_upstreams(_tasks, &_request.project_id, &_request.dependencies)?;
    let due = if origin == "dispatch" {
        resolve_due(_tasks, &_request.description, None)?
    } else {
        None
    };
    Ok(DirectiveTaskResult {
        created: true,
        task: insert_task(_tasks, _request, origin, due, None)?,
    })
}
mod close;
mod report;
pub(crate) use close::{check_pass, finish_answer};
pub use close::{finish_resolution, fixed_review_tip, require_report_checks};
pub(crate) fn project_check_policy(
    tasks: &TaskLifecycle,
    project: &str,
) -> Result<JsonValue, WeftonError> {
    Ok(tasks
        .machine_store()
        .get("projects", project)?
        .and_then(|mut row| row.fields.remove("policy"))
        .unwrap_or(JsonValue::Null))
}
pub(crate) fn check_required(
    tasks: &TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
    project: &str,
) -> Result<(), WeftonError> {
    let policy = project_check_policy(tasks, project)?;
    require_report_checks(tasks._state.store(), &policy, stored, project)
}
pub(super) use close::close_task_extra;
pub(super) use report::{
    TIP_MIN, creation_base_tip, directive_report_payload, live_tip, own_new_commit, partial_status,
    report_line, report_task_checked, report_tip, seat_commit_state,
};
/// The task mod's round limit, subject to the current project override.
pub fn project_round_limit(
    machine_store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    task_mod: Option<&JsonValue>,
) -> Result<u32, WeftonError> {
    let record = machine_store.get("projects", project_id)?;
    let policy = record
        .as_ref()
        .and_then(|r| r.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    Ok(wefton_mods::task_review(policy, task_mod).max_rework_rounds)
}

#[allow(clippy::too_many_arguments)]
fn apply_seat_move(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
    task: &TaskRecord,
    actor: &str,
    agent_id: &str,
    record_initial_history: bool,
    begin_cycle: bool,
) -> Result<
    (
        wefton_state_ports::store::StoredRecord,
        Vec<wefton_state_ports::store::AuditedChange>,
    ),
    WeftonError,
> {
    let mut updated = stored.clone();
    let declared = super::write_paths::stored_declared_paths(&stored.fields)?;
    if let Some(normalized) = super::write_paths::normalized_declared_paths(declared.as_deref())? {
        let items = normalized.into_iter().map(JsonValue::String).collect();
        put(
            &mut updated.fields,
            "declaredPaths",
            JsonValue::Array(items),
        );
    }
    let now = stamp(tasks)?;
    put(
        &mut updated.fields,
        "state",
        JsonValue::String(
            if task.state == TaskState::Pending {
                "PENDING"
            } else {
                "ASSIGNED"
            }
            .into(),
        ),
    );
    put(&mut updated.fields, "updatedAt", now.clone());
    put(&mut updated.fields, "assignedAt", now.clone());
    let mut extra_changes = Vec::new();
    let base = super::assignment_base(tasks, &task.project_id, &task.id, agent_id)?;
    let limit = || {
        project_round_limit(
            tasks.machine_store(),
            &task.project_id,
            stored.fields.get("mod"),
        )
    };
    let cycle = if begin_cycle {
        let epoch_from = super::owner_epoch(stored.fields.get("ownerEpoch"))?;
        let epoch_to = if task.assignee.is_some() {
            put(
                &mut updated.fields,
                "ownerEpoch",
                next_owner_epoch(stored.fields.get("ownerEpoch"))?,
            );
            epoch_from
                .checked_add(1)
                .ok_or_else(|| invalid("owner epoch is out of range"))?
        } else {
            epoch_from
        };
        if record_initial_history || task.assignee.is_some() {
            handover_history(
                &mut updated.fields,
                &stored.fields,
                &task.id,
                actor,
                &now,
                task.assignee.as_deref(),
                agent_id,
                epoch_from,
                epoch_to,
            )?;
        }
        append_dead_ends(
            tasks,
            &stored.fields,
            &task.id,
            agent_id,
            None,
            &mut updated.fields,
        );
        Some(wefton_state_ports::assignee::FreshCycle(
            tasks._state.store(),
            &task.id,
            &limit,
            &mut extra_changes,
        ))
    } else {
        None
    };
    wefton_state_ports::assignee::set_holder(&mut updated.fields, agent_id, base, cycle)?;
    if begin_cycle && task.assignee.as_deref().is_some_and(|old| old != agent_id) {
        wefton_state_ports::reminders::arm_handover(&mut updated.fields);
    }
    Ok((updated, extra_changes))
}

pub(super) fn commit_task_move(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    mut updated: wefton_state_ports::store::StoredRecord,
    mut extra_changes: Vec<wefton_state_ports::store::AuditedChange>,
) -> Result<crate::task_lifecycle::TaskRecord, WeftonError> {
    wefton_contracts::review_wait::end_review_wait(&mut updated.fields);
    let mut changes = Vec::with_capacity(1 + extra_changes.len());
    changes.push(wefton_state_ports::store::AuditedChange::Replace {
        collection: TASKS.into(),
        record: updated.clone(),
    });
    changes.append(&mut extra_changes);
    tasks._state.store().commit_batch(&changes)?;
    super::fire_post_move_commit_stop();
    if tasks._state.store().in_project_command() {
        // Staged (inside a public project_command): the command
        // collapses every write to this row into one write of the
        // first staged version + 1, so the move's own version + 1 is
        // one too high when the command already staged this row. Take
        // the number from what the store will really write: the staged
        // row itself, read back from this command's plan on this
        // thread — no race, unlike a read after a direct commit.
        return decode_record(&load_stored(tasks, &updated.id)?);
    }
    // The version the move wrote is known without looking: a Replace
    // stores record.version + 1 on the direct path (st_sqlite_batch),
    // and no entry of extra_changes writes this row again (a fresh
    // cycle only replaces the review_fix_loops row). No read after
    // the commit: a read here could adopt a newer version that an
    // unlocked write landed after the commit — and could fail after
    // the move is committed.
    updated.version = updated
        .version
        .checked_add(1)
        .ok_or_else(|| invalid("record version overflow"))?;
    decode_record(&updated)
}

fn lock_and_authorize_move(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    task_id: &str,
    actor: &str,
    agent_id: &str,
    action: &str,
    expected_version: Option<u64>,
) -> Result<
    (
        wefton_state_ports::store::project_lock::ProjectLock,
        wefton_state_ports::store::StoredRecord,
        TaskRecord,
    ),
    WeftonError,
> {
    if actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    if agent_id.trim().is_empty() {
        return Err(invalid("agentId must be a non-empty string"));
    }
    let project_id = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let lock = project_lock(tasks, &project_id)?;
    let stored = load_stored(tasks, task_id)?;
    // The caller's version, compared under this lock: a read of its
    // own before the call cannot fence the move, because another
    // hand-over can slip in between. A mismatch is the carry's clash:
    // the route re-reads and either resumes or refuses naming the
    // rival. Nothing is written here.
    if expected_version.is_some_and(|version| version != stored.version) {
        return Err(move_version_clash());
    }
    let task = decode_record(&stored)?;
    require_leader_or_human(tasks, &task.project_id, actor, action)?;
    require_holder(tasks, &task.project_id, agent_id)?;
    Ok((lock, stored, task))
}

/// The row moved after the caller stood on it: another hand-over
/// took it first. The carry route retries on this reason; it never
/// matches a store conflict, so the conflict replay leaves it alone.
fn move_version_clash() -> WeftonError {
    refuse_detail(
        ErrorCode::Conflict,
        "the task moved after this hand-over read it; routing again / 此任務在此移交讀取後已被移動；重新安排"
            .to_string(),
        "reason",
        JsonValue::String("handover_carry_clash".to_string()),
    )
}

pub(super) fn delegate_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
    expected_version: Option<u64>,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    let (_lock, stored, task) = lock_and_authorize_move(
        _tasks,
        _task_id,
        _actor,
        _agent_id,
        "task.delegate",
        expected_version,
    )?;
    let path: &[TaskState] = match task.state {
        TaskState::Pending => &[],
        TaskState::Assigned => &[TaskState::Ready, TaskState::Assigned],
        _ => &[TaskState::Assigned],
    };
    let mut from = task.state.clone();
    for next in path {
        assert_transition(&from, next)?;
        from = next.clone();
    }
    let resets_rework = wefton_task_rules::task_authority::delegate_resets_rework(
        task.assignee.as_deref(),
        _agent_id,
    )?;
    let (updated, extra_changes) = apply_seat_move(
        _tasks,
        &stored,
        &task,
        _actor,
        _agent_id,
        false,
        resets_rework,
    )?;
    let result = attempt.write(commit_task_move(_tasks, updated, extra_changes))?;
    audit_task(_tasks, _actor, "task.delegate", &result, None)?;
    Ok(result)
}
/// The hand-over's checks without the move: the caller authorizes and
/// validates before mutating any carry record, so a refused hand-over
/// changes nothing. The move itself checks again; a race that fails
/// there is compensated by the caller.
pub(super) fn authorize_handover(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
) -> Result<(), WeftonError> {
    let (_lock, _stored, task) =
        lock_and_authorize_move(_tasks, _task_id, _actor, _agent_id, "task.handover", None)?;
    require_live_seat(_tasks, &task.project_id, _agent_id)?;
    if !matches!(
        task.state,
        TaskState::Pending
            | TaskState::Ready
            | TaskState::Assigned
            | TaskState::InProgress
            | TaskState::Reported
            | TaskState::Verified
            | TaskState::Failed
    ) {
        return Err(refuse_detail(
            ErrorCode::InvalidTransition,
            "This task cannot be assigned in its current state. / 此任務目前的狀態不允許指派。"
                .to_string(),
            "reason",
            JsonValue::String("handover_state_invalid".to_string()),
        ));
    }
    if task.assignee.as_deref() == Some(_agent_id) {
        return Ok(());
    }
    handover_require_idle(_tasks, &task)?;
    // The move's own data checks, in its order, before any carry record
    // is written: a refusal here changes nothing at all, not even the
    // row version. The seat stand stays move-time: it has side effects
    // (folders), and its failures restore the record's fields.
    let epoch_from = super::owner_epoch(_stored.fields.get("ownerEpoch"))?;
    if task.assignee.is_some() {
        next_owner_epoch(_stored.fields.get("ownerEpoch"))?;
        epoch_from
            .checked_add(1)
            .ok_or_else(|| invalid("owner epoch is out of range"))?;
    }
    let history_len = match _stored.fields.get("handovers") {
        Some(JsonValue::Array(history)) => history.len(),
        None | Some(JsonValue::Null) => 0,
        _ => {
            return Err(refuse_detail(
                ErrorCode::IntegrityFailure,
                "Cannot verify the transfer data. Nothing was moved. / 無法驗證移轉資料。未移轉任何內容。"
                    .to_string(),
                "reason",
                JsonValue::String("transfer_data_invalid".to_string()),
            ));
        }
    };
    let drop_count = history_len.saturating_sub(64);
    if drop_count > 0 {
        super::owner_epoch(_stored.fields.get("handoversDropped"))?
            .checked_add(drop_count as u64)
            .ok_or_else(|| invalid("handoversDropped is out of range"))?;
    }
    Ok(())
}
/// Explicitly moves a task to another seat; reopens REPORTED tasks in place.
pub(super) fn handover_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
    expected_version: Option<u64>,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    let (_lock, stored, task) = lock_and_authorize_move(
        _tasks,
        _task_id,
        _actor,
        _agent_id,
        "task.handover",
        expected_version,
    )?;
    require_live_seat(_tasks, &task.project_id, _agent_id)?;
    if !matches!(
        task.state,
        TaskState::Pending
            | TaskState::Ready
            | TaskState::Assigned
            | TaskState::InProgress
            | TaskState::Reported
            | TaskState::Verified
            | TaskState::Failed
    ) {
        return Err(refuse_detail(
            ErrorCode::InvalidTransition,
            "This task cannot be assigned in its current state. / 此任務目前的狀態不允許指派。"
                .to_string(),
            "reason",
            JsonValue::String("handover_state_invalid".to_string()),
        ));
    }
    if task.assignee.as_deref() == Some(_agent_id) {
        // The seat already holds it. From REPORTED this reopens the task
        // for its reporter, like a delivered assignment does; otherwise
        // nothing changes.
        if !matches!(task.state, TaskState::Reported) {
            return Ok(task);
        }
        let mut patch = BTreeMap::new();
        put_state(_tasks, &mut patch, "ASSIGNED")?;
        put(&mut patch, "blocked", JsonValue::Bool(false));
        put(&mut patch, "updatedAt", stamp(_tasks)?);
        // The patch carries "state", so the stored write also ends the
        // review wait, like a delivered assignment does.
        let written = attempt.write(patch_stored(_tasks, _task_id, stored.version, patch))?;
        let result = decode_record(&written)?;
        audit_task(_tasks, _actor, "task.handover", &result, None)?;
        return Ok(result);
    }
    handover_require_idle(_tasks, &task)?;
    let (mut updated, extra_changes) =
        apply_seat_move(_tasks, &stored, &task, _actor, _agent_id, true, true)?;
    put(&mut updated.fields, "blocked", JsonValue::Bool(false));
    put(&mut updated.fields, "dispatchedBy", JsonValue::Null);
    let result = attempt.write(commit_task_move(_tasks, updated, extra_changes))?;
    audit_task(_tasks, _actor, "task.handover", &result, None)?;
    Ok(result)
}
/// A retired seat takes no task, like an ask transfer refuses one.
fn require_live_seat(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _project_id: &str,
    _agent_id: &str,
) -> Result<(), WeftonError> {
    let retired = _tasks
        ._agents
        .roster(_project_id)?
        .into_iter()
        .filter(|entry| {
            entry.project_id == _project_id && entry.agent_id.as_deref() == Some(_agent_id)
        })
        .flat_map(|entry| entry.statuses.into_values())
        .any(|status| status.eq_ignore_ascii_case("retired"));
    if retired {
        return Err(refuse_detail(
            ErrorCode::Conflict,
            "the target agent is retired / 目標席位已退役".to_string(),
            "reason",
            JsonValue::String("agent_retired".to_string()),
        ));
    }
    Ok(())
}
/// The old seat must hold no running turn for the task: a queued message is
/// fenced by the new epoch at delivery, but a running turn is stopped first.
fn handover_require_idle(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task: &crate::task_lifecycle::TaskRecord,
) -> Result<(), WeftonError> {
    let Some(old) = _task.assignee.as_deref() else {
        return Ok(());
    };
    let store = _tasks._state.store();
    let live = store
        .get("agents", old)?
        .and_then(|agent| match agent.fields.get("currentTurn") {
            Some(JsonValue::Object(turn)) => turn.get("messageId").cloned(),
            _ => None,
        });
    let running = store.get("runner-running", &format!("{}:{old}", _task.project_id))?;
    let runner = running
        .as_ref()
        .and_then(|row| match row.fields.get("message_id") {
            Some(JsonValue::String(id)) => Some(id.as_str()),
            _ => None,
        });
    let occupied = store.list("messages", &|row| {
        let field = |key: &str| match row.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        field("project_id") == Some(_task.project_id.as_str())
            && field("task_id") == Some(_task.id.as_str())
            && field("to") == Some(old)
            && (live
                .as_ref()
                .is_some_and(|held| matches!(held, JsonValue::String(id) if id == &row.id))
                || runner == Some(row.id.as_str())
                || (field("type") == Some("TASK_ASSIGN")
                    && matches!(field("delivery_state"), Some("ROUTED" | "INJECTED"))))
    })?;
    if !occupied.is_empty() {
        return Err(refuse_detail(
            ErrorCode::Conflict,
            "The task's current seat is still working on it. Stop that turn, then hand over. / 此任務的目前席位仍在處理中；請先停止該回合再移交。"
                .to_string(),
            "reason",
            JsonValue::String("handover_owner_busy".to_string()),
        ));
    }
    Ok(())
}
/// The move joins the task's handover history in the transfer shape, capped
/// like one, so `task show` reads every move the same way.
#[allow(clippy::too_many_arguments)]
fn handover_history(
    _patch: &mut BTreeMap<String, JsonValue>,
    _fields: &BTreeMap<String, JsonValue>,
    _task_id: &str,
    _actor: &str,
    _now: &JsonValue,
    _from: Option<&str>,
    _to: &str,
    _epoch_from: u64,
    _epoch_to: u64,
) -> Result<(), WeftonError> {
    let at = match _now {
        JsonValue::String(at) => at.clone(),
        _ => return Err(invalid("handover time is not a string")),
    };
    let number = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
    let mut history: Vec<JsonValue> = match _fields.get("handovers") {
        Some(JsonValue::Array(history)) => history.clone(),
        None | Some(JsonValue::Null) => Vec::new(),
        _ => {
            return Err(refuse_detail(
                ErrorCode::IntegrityFailure,
                "Cannot verify the transfer data. Nothing was moved. / 無法驗證移轉資料。未移轉任何內容。"
                    .to_string(),
                "reason",
                JsonValue::String("transfer_data_invalid".to_string()),
            ));
        }
    };
    history.push(JsonValue::Object(BTreeMap::from([
        (
            "requestId".into(),
            JsonValue::String(format!("handover:{_task_id}:{_epoch_to}")),
        ),
        ("actor".into(), JsonValue::String(_actor.into())),
        ("at".into(), JsonValue::String(at)),
        (
            "fromSeat".into(),
            _from.map_or(JsonValue::Null, |seat| JsonValue::String(seat.into())),
        ),
        ("toSeat".into(), JsonValue::String(_to.into())),
        ("epochFrom".into(), number(_epoch_from)),
        ("epochTo".into(), number(_epoch_to)),
    ])));
    let drop_count = history.len().saturating_sub(64);
    if drop_count > 0 {
        history.drain(..drop_count);
        let dropped = super::owner_epoch(_fields.get("handoversDropped"))?
            .checked_add(drop_count as u64)
            .ok_or_else(|| invalid("handoversDropped is out of range"))?;
        _patch.insert("handoversDropped".into(), number(dropped));
    }
    _patch.insert("handovers".into(), JsonValue::Array(history));
    Ok(())
}
pub(super) fn cancel_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    if _actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    let project_id = decode_record(&load_stored(_tasks, _task_id)?)?.project_id;
    wefton_state_ports::store::project_command(_tasks._state.store(), &project_id, false, || {
        let _lock = project_lock(_tasks, &project_id)?;
        let stored = load_stored(_tasks, _task_id)?;
        let task = decode_record(&stored)?;
        require_leader_or_human(_tasks, &task.project_id, _actor, "task.cancel")?;
        assert_transition(&task.state, &TaskState::Cancelled)?;
        let mut patch = BTreeMap::new();
        let now = stamp(_tasks)?;
        put(
            &mut patch,
            "state",
            JsonValue::String("CANCELLED".to_string()),
        );
        put(&mut patch, "updatedAt", now.clone());
        put(&mut patch, "reviewCopy", JsonValue::Null);
        let mut cancelled = stored;
        wefton_contracts::review_wait::end_review_wait(&mut cancelled.fields);
        cancelled.fields.extend(patch);
        let result = decode_record(&cancelled)?;
        let obligation = task_audit(_actor, "task.cancel", &result, &JsonValue::Null, None)?;
        _tasks._state.store().commit_audited_at_head(
            &[wefton_state_ports::store::AuditedChange::Replace {
                collection: TASKS.into(),
                record: cancelled,
            }],
            &[obligation],
        )?;
        Ok(result)
    })
}

/// One promotion of a task that the drop must not cancel: the batch
/// and the merged tip when it is known.
pub(crate) struct PromotedBatch {
    pub(crate) id: String,
    pub(crate) tip: Option<String>,
}

/// The task's promotion, from its own stamp or from the promoted batch
/// that names it: `integratedBatch`, a `promotedUnchecked` waiver, or a
/// batch in state `promoted` whose members hold the task. One bounded
/// scan; the batch collection lives in the review crate and is read here
/// by name, like the integration queue below.
pub(crate) fn promoted_batch_of(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    stored: &wefton_state_ports::store::StoredRecord,
    task_id: &str,
) -> Result<Option<PromotedBatch>, WeftonError> {
    let stamped = match stored.fields.get("integratedBatch") {
        Some(JsonValue::String(batch)) if !batch.trim().is_empty() => Some(batch.clone()),
        _ => None,
    };
    let waived = stored
        .fields
        .get("promotedUnchecked")
        .is_some_and(|value| !matches!(value, JsonValue::Null));
    let task_tip = match stored.fields.get("tip") {
        Some(JsonValue::String(tip)) if !tip.trim().is_empty() => Some(tip.clone()),
        _ => None,
    };
    if let Some(batch) = stamped.clone() {
        let tip = match store.get("integration-batches", &batch)? {
            Some(row) => match row.fields.get("stackedTip") {
                Some(JsonValue::String(tip)) if !tip.trim().is_empty() => Some(tip.clone()),
                _ => task_tip.clone(),
            },
            None => task_tip.clone(),
        };
        return Ok(Some(PromotedBatch { id: batch, tip }));
    }
    if waived {
        return Ok(Some(PromotedBatch {
            id: "promotedUnchecked".to_string(),
            tip: task_tip.clone(),
        }));
    }
    let wefton_state_ports::store::Bounded::Complete(batches) = store.list_bounded(
        "integration-batches",
        &|row| {
            matches!(row.fields.get("projectId"), Some(JsonValue::String(project)) if project == project_id)
                && matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "promoted")
        },
        512,
        2_000_000,
    )?
    else {
        return Err(invalid("promoted batch scan exceeds its limit"));
    };
    for batch in batches {
        let member = match batch.fields.get("publishingMembers") {
            Some(JsonValue::Object(members)) => members.contains_key(task_id),
            _ => false,
        };
        if member {
            let tip = match batch.fields.get("stackedTip") {
                Some(JsonValue::String(tip)) if !tip.trim().is_empty() => Some(tip.clone()),
                _ => task_tip.clone(),
            };
            return Ok(Some(PromotedBatch {
                id: batch.id.clone(),
                tip,
            }));
        }
    }
    Ok(None)
}

/// A batch in state `publishing` whose members hold the task: the
/// promotion may already have moved main, with the task stamp still
/// unwritten. Dropping (or force-cancelling) the member now would lose
/// the stamp and call merged work unmerged. One bounded scan, like the
/// promoted scan above.
pub(crate) fn publishing_batch_of(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    let wefton_state_ports::store::Bounded::Complete(batches) = store.list_bounded(
        "integration-batches",
        &|row| {
            matches!(row.fields.get("projectId"), Some(JsonValue::String(project)) if project == project_id)
                && matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "publishing")
        },
        512,
        2_000_000,
    )?
    else {
        return Err(invalid("publishing batch scan exceeds its limit"));
    };
    for batch in batches {
        let member = match batch.fields.get("publishingMembers") {
            Some(JsonValue::Object(members)) => members.contains_key(task_id),
            _ => false,
        };
        if member {
            return Ok(Some(batch.id.clone()));
        }
    }
    Ok(None)
}

/// The leader drops a task that is no longer wanted or was finished
/// elsewhere, in any state but DONE. Nothing of it is merged; its
/// commit is kept and named on the record. Its live messages (notices,
/// open questions, review and rework requests) are withdrawn, its
/// review wait and parked blocker end, its leader-inbox notices go, it
/// leaves the integration queue so it can never be promoted. All of it commits in one audited
/// transaction, or nothing does. A DONE task, and a task whose work is
/// already promoted to main, are refused: a merged outcome stays and is
/// never called unmerged. A member of a batch in state `publishing` is
/// refused too: its work is being taken in at this moment, and the
/// promotion may already have moved main. A FAILED or CANCELLED task,
/// and a second drop, answer "already closed" and succeed without
/// changing anything. Review copies stay attached: the drop removes
/// none, it only names those that hold changes, and the regular sweep
/// takes idle ones later.
pub(super) fn drop_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _reason: &str,
    completion: &mut dyn FnMut() -> Result<
        Vec<wefton_state_ports::store::AuditedChange>,
        WeftonError,
    >,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<crate::task_lifecycle::DropOutcome, wefton_foundation::core_error::WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    if _actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    if _reason.trim().is_empty() {
        return Err(invalid("reason must not be empty"));
    }
    let project_id = decode_record(&load_stored(_tasks, _task_id)?)?.project_id;
    let _lock = project_lock(_tasks, &project_id)?;
    let stored = load_stored(_tasks, _task_id)?;
    let task = decode_record(&stored)?;
    require_leader_or_human(_tasks, &task.project_id, _actor, "task.drop")?;
    match &task.state {
        TaskState::Done => {
            return Err(refuse_detail(
                ErrorCode::Conflict,
                format!(
                    "task {_task_id} is DONE and cannot be dropped: its outcome is merged, and a finished task keeps it / 任務 {_task_id} 已完成，無法捨棄：其結果已合併，既定結果予以保留"
                ),
                "reason",
                JsonValue::String("task_drop_refused_done".to_string()),
            ));
        }
        TaskState::Failed | TaskState::Cancelled => {
            return Ok(crate::task_lifecycle::DropOutcome {
                record: task,
                already_closed: true,
            });
        }
        _ => {}
    }
    assert_transition(&task.state, &TaskState::Cancelled)?;
    let store = _tasks._state.store();
    // A promotion in flight may already have moved main with the task
    // stamp still unwritten; dropping the member now would lose the
    // stamp and call merged work unmerged. The check stands under the
    // same lock as the drop's commit. The caller names the one command
    // that finishes a stale promotion.
    if let Some(batch) = publishing_batch_of(store, &project_id, _task_id)? {
        let mut error = refuse_detail(
            ErrorCode::Conflict,
            format!(
                "task {_task_id} cannot be dropped: its work is being taken in at this moment (batch {batch}); try again / 任務 {_task_id} 無法捨棄：其工作此刻正在併入（批次 {batch}），請稍後再試",
            ),
            "reason",
            JsonValue::String("task_drop_refused_publishing".to_string()),
        );
        error
            .details
            .insert("batch".into(), JsonValue::String(batch));
        return Err(error);
    }
    let mut patch = BTreeMap::new();
    if close::finish(_tasks, &stored, _actor, close::Finish::Drop, &mut patch)? {
        let mut updated = stored.clone();
        let note = format!("closed by {_actor}: already landed on main");
        updated.fields.extend(patch);
        put(
            &mut updated.fields,
            "closeNote",
            JsonValue::String(note.clone()),
        );
        wefton_contracts::review_wait::end_review_wait(&mut updated.fields);
        let record = decode_record(&updated)?;
        let data = BTreeMap::from([
            ("taskId".into(), JsonValue::String(record.id.clone())),
            ("gate".into(), JsonValue::String("B6".into())),
            ("actor".into(), JsonValue::String(_actor.into())),
            ("note".into(), JsonValue::String(note)),
            (
                "before".into(),
                JsonValue::String(state_text(&task.state).into()),
            ),
            (
                "after".into(),
                JsonValue::String(state_text(&record.state).into()),
            ),
        ]);
        let extra = completion()?;
        require_leader_or_human(_tasks, &project_id, _actor, "task.drop")?;
        attempt.write(super::n01_audit::commit_close(
            _tasks,
            updated,
            _actor,
            &record,
            data,
            &extra,
            Vec::new(),
        ))?;
        return Ok(crate::task_lifecycle::DropOutcome {
            record,
            already_closed: false,
        });
    }
    // Only an incomplete publication with no report tip needs this
    // fallback. Membership in an earlier batch cannot settle a new tip.
    if record_text(&stored, "tip").is_none()
        && let Some(batch) = promoted_batch_of(store, &project_id, &stored, _task_id)?
    {
        let mut error = refuse_detail(
            ErrorCode::Conflict,
            format!(
                "task {_task_id} is already promoted to main in batch {} and cannot be dropped: merged work stays merged, close it as done instead / 任務 {_task_id} 已在批次 {} 併入 main，無法捨棄：已合併的工作予以保留，請改以完成關閉",
                batch.id, batch.id,
            ),
            "reason",
            JsonValue::String("task_drop_refused_promoted".to_string()),
        );
        error
            .details
            .insert("batch".into(), JsonValue::String(batch.id));
        if let Some(tip) = batch.tip {
            error.details.insert("tip".into(), JsonValue::String(tip));
        }
        return Err(error);
    }
    let now = stamp(_tasks)?;
    // Its commit is kept (nothing here touches git or worktrees) and named.
    let commit = match stored.fields.get("tip") {
        Some(JsonValue::String(tip)) if !tip.trim().is_empty() => Some(tip.clone()),
        _ => None,
    };
    let mut fields = stored.fields.clone();
    fields.insert("state".into(), JsonValue::String("CANCELLED".into()));
    fields.insert("updatedAt".into(), now.clone());
    // Review copies stay attached: the drop removes none, it only
    // names those that hold changes, and the regular sweep takes idle
    // ones later by its own rules.
    fields.insert(
        "closeNote".into(),
        JsonValue::String(match commit.as_deref() {
            Some(tip) => format!(
                "dropped by {_actor}: closed WITHOUT merging: {}, the work stays at {tip}",
                _reason.trim()
            ),
            None => format!("dropped by {_actor}: {}", _reason.trim()),
        }),
    );
    fields.insert(
        "dropReason".into(),
        JsonValue::String(_reason.trim().to_string()),
    );
    fields.insert("droppedAt".into(), now.clone());
    match commit.clone() {
        Some(tip) => fields.insert("droppedCommit".into(), JsonValue::String(tip)),
        None => fields.remove("droppedCommit"),
    };
    // Its review wait, seat wish and parked blocker end with it.
    wefton_contracts::review_wait::end_review_wait(&mut fields);
    fields.insert("blocked".into(), JsonValue::Bool(false));
    fields.remove("lastBlocker");
    let mut updated = stored.clone();
    updated.fields = fields;
    let mut changes = vec![AuditedChange::Replace {
        collection: TASKS.into(),
        record: updated.clone(),
    }];
    // Its live messages end: notices, open questions, review and rework
    // requests alike. Delivered ones stay as history.
    let live: Vec<String> = ["QUEUED", "ROUTED", "INJECTED"].map(str::to_string).into();
    let wefton_state_ports::store::Bounded::Complete(ending) = store.list_bounded("messages", &|row| {
        matches!(row.fields.get("task_id"), Some(JsonValue::String(id)) if id == _task_id)
            && matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if live.iter().any(|live| live == state))
    },4096,4_096_000)? else {return Err(invalid("drop notice scan limit"));};
    let withdrawn = ending.len();
    changes.extend(ending.into_iter().map(|mut record| {
        record.fields.insert(
            "delivery_state".into(),
            JsonValue::String("WITHDRAWN".into()),
        );
        record.fields.insert(
            "withdrawnReason".into(),
            JsonValue::String("task_dropped".into()),
        );
        AuditedChange::Replace {
            collection: "messages".into(),
            record,
        }
    }));
    // It leaves the integration queue, so it can never be promoted. (The
    // queue lives in the review crate; this is its collection by name.)
    if let Some(queued) = store.get("integration-queue", _task_id)? {
        changes.push(AuditedChange::Delete {
            collection: "integration-queue".into(),
            id: queued.id.clone(),
            version: queued.version,
        });
    }
    // Its leader-inbox notices go: what drop ends is found by the one
    // function that knows every notice about the task, also those that
    // name only a message of it. The agent alone never matches, so a
    // second task of the same seat keeps its notices.
    if let Some(change) =
        wefton_state_ports::leader_inbox::clear_task(store, &project_id, _task_id)?
    {
        changes.push(change);
    }
    // Dependents read the dropped task's state through the same gate as every close.
    let mut obligations = Vec::new();
    let mut data = BTreeMap::from([
        ("taskId".into(), JsonValue::String(_task_id.to_string())),
        (
            "reason".into(),
            JsonValue::String(_reason.trim().to_string()),
        ),
        (
            "commit".into(),
            commit.map(JsonValue::String).unwrap_or(JsonValue::Null),
        ),
        (
            "before".into(),
            JsonValue::String(state_text(&task.state).into()),
        ),
        ("after".into(), JsonValue::String("CANCELLED".into())),
        (
            "withdrawn".into(),
            JsonValue::Number(JsonNumber::Unsigned(withdrawn as u64)),
        ),
        ("told".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
    ]);
    data.insert("gate".into(), JsonValue::String("B6".into()));
    data.insert("actor".into(), JsonValue::String(_actor.to_string()));
    if let Some(tip) = match stored.fields.get("tip") {
        Some(JsonValue::String(tip)) if !tip.trim().is_empty() => Some(tip.clone()),
        _ => None,
    } {
        data.insert(
            "note".into(),
            JsonValue::String(format!(
                "closed WITHOUT merging: {}, the work stays at {tip}",
                _reason.trim()
            )),
        );
    }
    obligations.push(drop_obligation(
        _actor,
        "task.drop",
        &project_id,
        _task_id,
        updated.version,
        data,
    )?);
    require_leader_or_human(_tasks, &project_id, _actor, "task.drop")?;
    attempt.write(store.commit_audited_at_head(&changes, &obligations))?;
    Ok(crate::task_lifecycle::DropOutcome {
        record: decode_record(&load_stored(_tasks, _task_id)?)?,
        already_closed: false,
    })
}

/// One audit obligation of a drop, keyed like the close's own.
fn drop_obligation(
    actor: &str,
    action: &str,
    project: &str,
    task: &str,
    version: u64,
    mut data: BTreeMap<String, JsonValue>,
) -> Result<wefton_state_ports::store::AuditObligation, WeftonError> {
    let event_id = format!("{action}:{task}:{version}");
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let scope = JsonValue::Object(
        [
            ("projectId".into(), JsonValue::String(project.to_string())),
            ("taskId".into(), JsonValue::String(task.to_string())),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(wefton_state_ports::store::AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}
pub(super) fn set_task_blocked(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _blocked: bool,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    if _actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    let project_id = decode_record(&load_stored(_tasks, _task_id)?)?.project_id;
    let _lock = project_lock(_tasks, &project_id)?;
    let stored = load_stored(_tasks, _task_id)?;
    let task = decode_record(&stored)?;
    wefton_task_rules::task_authority::validate_blocked_authority(
        _actor,
        task.assignee.as_deref(),
        Some(&task.creator),
    )
    .map_err(|mut error| {
        error
            .details
            .insert("taskId".into(), JsonValue::String(_task_id.into()));
        error
    })?;
    if task.blocked == _blocked {
        return Ok(task);
    }
    let mut patch = BTreeMap::new();
    put(&mut patch, "blocked", JsonValue::Bool(_blocked));
    put(&mut patch, "updatedAt", stamp(_tasks)?);
    let written = attempt.write(patch_stored(_tasks, _task_id, stored.version, patch))?;
    decode_record(&written)
}
pub(super) fn is_check_name(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_CHECK_NAME_CHARS
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
pub(super) fn is_task_id(value: &str) -> bool {
    value.len() == 37
        && value.starts_with("task_")
        && value
            .bytes()
            .skip(5)
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(super) fn check_names(checks: &[String]) -> Result<(), WeftonError> {
    if checks.len() > MAX_META_CHECKS || !checks.iter().all(|name| is_check_name(name)) {
        return Err(invalid_meta("task checks must be distinct check names"));
    }
    let mut seen = BTreeMap::new();
    for name in checks {
        if seen.insert(name.clone(), ()).is_some() {
            return Err(invalid_meta("task checks must be distinct check names"));
        }
    }
    Ok(())
}
