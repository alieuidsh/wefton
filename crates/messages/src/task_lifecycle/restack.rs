//! Same-owner restack requests and verified restack delta scopes.
//!
//! When a reviewed row conflicts with current main on its own, the
//! integrator holds the batch and this owner moves the task back to
//! in-progress for the SAME assignee with a durable restack request,
//! message delivery, and queued worker run — all in one atomic store
//! transaction. No synthetic FAIL is recorded and no review round is
//! charged. The worker answers by reporting a new tip descending from
//! the requested target; `build_restack_scope` proves target ancestry
//! and computes changed/dropped patches and changed files.

use std::collections::BTreeMap;

use wefton_contracts::proto_envelope::{EnvelopeInput, create_envelope};
use wefton_contracts::proto_vocab::{MessagePriority, MessageType, TaskState};
#[cfg(not(windows))]
use wefton_contracts::restack_scope::{
    RESTACK_MAX_FILES, RESTACK_MAX_PATCHES, RestackScope, is_oid,
};
#[cfg(windows)]
use wefton_contracts::restack_scope::{RestackScope, is_oid};
use wefton_execution_ports::join_scope::join_git_args;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StoredRecord};

use super::codec::{decode_record, invalid, load_stored, put, stamp};
use super::flow::task_audit;
use super::{TASKS, TaskLifecycle};

fn refuse(reason: &str, message: String) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details,
    }
}

/// At most this many automatic joins per task; afterwards the leader hears it.
pub const MAX_JOINS: u64 = 3;

/// What makes a join request different from a rebase restack: the reviewer
/// that passed the task and will judge the join. The conflicting files
/// are named in the request message only, never stored: Git tells them at
/// any time from the three ids on the row.
pub struct JoinParams {
    pub files: Vec<String>,
    pub unnamed: usize,
    pub reviewer: String,
}

/// The join tip a verification bound itself to, if any.
pub(super) fn join_tip(restack: &BTreeMap<String, JsonValue>) -> Option<&str> {
    str_field(restack, "joinTip")
}

fn str_field<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

fn u64_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> u64 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => *n as u64,
        _ => 0,
    }
}

fn ensure_assignee_live(
    tasks: &TaskLifecycle,
    project_id: &str,
    assignee: &str,
) -> Result<(), WeftonError> {
    let store = tasks._state.store();
    if let Some(agent) = store.get("agents", assignee)? {
        if str_field(&agent.fields, "projectId") != Some(project_id)
            || str_field(&agent.fields, "status") == Some("RETIRED")
        {
            return Err(refuse(
                "restack_owner_unavailable",
                format!(
                    "assignee {assignee} is retired or outside project / 受派人 {assignee} 已停用或不屬於此專案"
                ),
            ));
        }
        return Ok(());
    }
    // Check AgentService if store-based agent row is absent (unit-test fakes).
    let in_roster = tasks
        ._agents
        .roster(project_id)?
        .into_iter()
        .any(|e| e.project_id == project_id && e.agent_id.as_deref() == Some(assignee));
    if !in_roster {
        return Err(refuse(
            "restack_owner_unavailable",
            format!(
                "assignee {assignee} is not available in project / 受派人 {assignee} 在專案中不可用"
            ),
        ));
    }
    Ok(())
}

/// Ask the original worker to restack `task_id` onto `target`.
/// `old_base`/`reviewed` pin the approved range being replaced.
/// Atomically persists the restack transition, delivers a `restack_request`
/// message into the worker's inbox, and queues a runner wakeup row.
pub fn request_restack(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    old_base: &str,
    reviewed: &str,
    target: &str,
    reset: bool,
) -> Result<JsonValue, WeftonError> {
    let kind = if reset { "reset" } else { "rebase" };
    request_restack_inner(
        tasks, task_id, actor, old_base, reviewed, target, kind, None,
    )
}

/// Ask the original worker to JOIN `task_id` with the project's main: merge
/// `target` into its branch, resolving the named conflicting files by hand,
/// keeping the purpose of both sides and changing nothing else. It is no
/// failed review (no rework round is charged); at most [`MAX_JOINS`] joins
/// per task, then the caller hears `join_limit`.
#[allow(clippy::too_many_arguments)]
pub fn request_join(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    old_base: &str,
    reviewed: &str,
    target: &str,
    files: Vec<String>,
    unnamed: usize,
    reviewer: &str,
) -> Result<JsonValue, WeftonError> {
    // Message only, never stored: empty names are dropped, the rest pass
    // through as the probe quoted them.
    let files: Vec<String> = files.into_iter().filter(|file| !file.is_empty()).collect();
    request_restack_inner(
        tasks,
        task_id,
        actor,
        old_base,
        reviewed,
        target,
        "join",
        Some(JoinParams {
            files,
            unnamed,
            reviewer: reviewer.to_string(),
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn request_restack_inner(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    old_base: &str,
    reviewed: &str,
    target: &str,
    kind: &str,
    join: Option<JoinParams>,
) -> Result<JsonValue, WeftonError> {
    if actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    if !is_oid(old_base) || !is_oid(reviewed) || !is_oid(target) {
        return Err(invalid("restack ranges must be full commit ids"));
    }

    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    let Some(assignee) = task.assignee.clone() else {
        return Err(refuse(
            "restack_owner_unavailable",
            format!(
                "task {task_id} has no assignee to restack it / 任務 {task_id} 沒有可重新疊加的負責人"
            ),
        ));
    };
    ensure_assignee_live(tasks, &task.project_id, &assignee)?;

    let on_main = work_still_on_current_main(tasks, &stored)?;
    // Idempotent replay check MUST precede the REPORTED state check because the
    // first transition moves the task to IN_PROGRESS.
    if let Some(JsonValue::Object(existing)) = stored.fields.get("restack")
        && str_field(existing, "state") == Some("pending")
        && str_field(existing, "target") == Some(target)
        && str_field(existing, "oldBase") == Some(old_base)
        && str_field(existing, "reviewed") == Some(reviewed)
        && str_field(existing, "kind") == Some(kind)
        && !on_main
    {
        let mut out = BTreeMap::new();
        out.insert("task".into(), JsonValue::String(task_id.to_string()));
        out.insert("state".into(), JsonValue::String("pending".into()));
        out.insert("assignee".into(), JsonValue::String(assignee));
        if let Some(msg_id) = str_field(existing, "id") {
            out.insert("message".into(), JsonValue::String(msg_id.to_string()));
        }
        if let Some(run_id) = str_field(existing, "runId") {
            out.insert("runId".into(), JsonValue::String(run_id.to_string()));
        }
        return Ok(JsonValue::Object(out));
    }

    // A join is counted per request, not per report: retries of the same
    // pending join (a refused report, a FAIL verdict) cost nothing.
    let joins = u64_field(&stored.fields, "joins");
    if join.is_some() && joins >= MAX_JOINS {
        return Err(refuse(
            "join_limit",
            format!(
                "task {task_id} already joined {joins} times; the worker could not join it / 任務 {task_id} 已合併 {joins} 次；工人無法合併"
            ),
        ));
    }

    if on_main
        || str_field(&stored.fields, "tip") != Some(reviewed)
        || str_field(&stored.fields, "assignedBase") != Some(old_base)
        || (wefton_feature_ports::review_freshness::selected_pass(&stored.fields).is_none()
            && wefton_feature_ports::messages::delivered_review_skip(&stored.fields).is_none())
    {
        return Err(refuse(
            "restack_approval_changed",
            "Restack approval changed / 重新疊加核准已變更".into(),
        ));
    }
    if !matches!(task.state, TaskState::Reported | TaskState::Done) {
        return Err(refuse(
            "restack_task_not_reported",
            format!(
                "task {task_id} is not REPORTED; only a reported row can be restacked / 任務 {task_id} 尚未回報；只有已回報的列可以重新疊加"
            ),
        ));
    }
    let bind_reset = |fields: &mut BTreeMap<String, JsonValue>| {
        if kind == "reset" {
            put(fields, "assignedBase", JsonValue::String(target.into()));
            put(fields, "reviews", JsonValue::Array(Vec::new()));
        }
    };
    let suffix = if kind == "reset" {
        wefton_foundation::sha256_hex(format!("{reviewed}:{target}").as_bytes())
    } else {
        target.to_owned()
    };
    let run_row_id = format!("restack-{task_id}-{}", &suffix[..12]);
    let idem = format!("restack:{task_id}:{suffix}");

    // A retry that lost its task row (delivery ran, the row was restored
    // to pre-request) re-binds the live request instead of minting a
    // second one: the message and run already exist under deterministic
    // keys, and a second `task.restack` audit at this revision would
    // collide. Only the task row is touched; the request keeps its ids,
    // its audit, and its joins count: nothing is sent or counted twice.
    if !stored.fields.contains_key("restack") {
        let store = tasks._state.store();
        if let Some(run) = store.get("runs", &run_row_id)?
            && str_field(&run.fields, "taskId") == Some(task_id)
            && str_field(&run.fields, "requestId") == Some(idem.as_str())
            && matches!(str_field(&run.fields, "status"), Some("queued"))
            && let Some(msg_id) = str_field(&run.fields, "requestMessageId")
            && let Some(msg) = store.get("messages", msg_id)?
            && str_field(&msg.fields, "idempotency_key") == Some(idem.as_str())
            && let Some(JsonValue::Object(body)) = msg.fields.get("body")
            && str_field(body, "kind")
                == Some(if join.is_some() {
                    "join_request"
                } else {
                    "restack_request"
                })
            && str_field(body, "oldBase") == Some(old_base)
            && str_field(body, "reviewed") == Some(reviewed)
            && str_field(body, "target") == Some(target)
        {
            let msg_id = msg_id.to_owned();
            let run_id = str_field(&run.fields, "runId")
                .unwrap_or_default()
                .to_owned();
            let now_iso = match stamp(tasks)? {
                JsonValue::String(s) => s,
                _ => "1970-01-01T00:00:00.000Z".to_string(),
            };
            let reviewer = join.as_ref().map(|params| params.reviewer.clone());
            let version = stored.version;
            store
                .update("tasks", task_id, Some(version), &mut |task| {
                    let mut restack = BTreeMap::new();
                    restack.insert("id".into(), JsonValue::String(msg_id.clone()));
                    restack.insert("runId".into(), JsonValue::String(run_id.clone()));
                    restack.insert("runRowId".into(), JsonValue::String(run_row_id.clone()));
                    restack.insert("task".into(), JsonValue::String(task_id.to_string()));
                    restack.insert("oldBase".into(), JsonValue::String(old_base.to_string()));
                    restack.insert("reviewed".into(), JsonValue::String(reviewed.to_string()));
                    restack.insert("target".into(), JsonValue::String(target.to_string()));
                    restack.insert("state".into(), JsonValue::String("pending".into()));
                    restack.insert("kind".into(), JsonValue::String(kind.into()));
                    if let Some(reviewer) = &reviewer
                        && !reviewer.trim().is_empty()
                    {
                        restack.insert("reviewer".into(), JsonValue::String(reviewer.clone()));
                    }
                    put(&mut task.fields, "restack", JsonValue::Object(restack));
                    put(&mut task.fields, "restackScope", JsonValue::Null);
                    bind_reset(&mut task.fields);
                    put(
                        &mut task.fields,
                        "state",
                        JsonValue::String("IN_PROGRESS".into()),
                    );
                    put(
                        &mut task.fields,
                        "updatedAt",
                        JsonValue::String(now_iso.clone()),
                    );
                    Ok(Some(task.clone()))
                })
                .map_err(|_| {
                    refuse(
                        "restack_approval_changed",
                        "Restack approval changed / 重新疊加核准已變更".into(),
                    )
                })?;
            let mut out = BTreeMap::new();
            out.insert("task".into(), JsonValue::String(task_id.to_string()));
            out.insert("state".into(), JsonValue::String("pending".into()));
            out.insert("assignee".into(), JsonValue::String(assignee.clone()));
            out.insert("message".into(), JsonValue::String(msg_id));
            out.insert("runId".into(), JsonValue::String(run_id));
            if join.is_some() {
                out.insert("kind".into(), JsonValue::String("join".into()));
                out.insert(
                    "joins".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64_field(&stored.fields, "joins"))),
                );
            }
            return Ok(JsonValue::Object(out));
        }
    }

    let request_id = wefton_foundation::core_ids::opaque_id_text(
        &wefton_foundation::core_ids::new_id("msg")
            .map_err(|_| invalid("could not allocate a restack request id"))?,
    )
    .to_string();
    let run_id = wefton_foundation::core_ids::opaque_id_text(
        &wefton_foundation::core_ids::new_id("run")
            .map_err(|_| invalid("could not allocate a restack run id"))?,
    )
    .to_string();

    let store = tasks._state.store();
    let counter = store.get("message-sequences", &task.project_id)?;
    // The counter row is the one source; the collection is read only to
    // fill it once when it is missing.
    let base = match &counter {
        Some(counter) => u64_field(&counter.fields, "seq"),
        None => store
            .list("messages", &|rec| {
                str_field(&rec.fields, "project_id") == Some(task.project_id.as_str())
            })?
            .iter()
            .map(|r| u64_field(&r.fields, "seq"))
            .max()
            .unwrap_or(0),
    };
    let next_seq = base.checked_add(1).ok_or_else(|| {
        refuse(
            "message_sequence_exhausted",
            "message sequence exhausted".to_string(),
        )
    })?;

    let from_agent = actor
        .strip_prefix("agent:")
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            tasks
                ._agents
                .current_leader(&task.project_id)
                .ok()
                .flatten()
        })
        .unwrap_or_else(|| actor.to_string());
    let now_iso = match stamp(tasks)? {
        JsonValue::String(s) => s,
        _ => "1970-01-01T00:00:00.000Z".to_string(),
    };
    let text = match &join {
        Some(params) => {
            // After the worker merges, git itself lists every conflict in
            // the seat; the message names at most twenty and counts the rest.
            let list = "git diff --name-only --diff-filter=U";
            let files = if params.files.is_empty() && params.unnamed > 0 {
                "the conflicting files".to_string()
            } else if params.files.is_empty() {
                "none that git can name (this branch and main were merged into each other more than once: merge main once more and report / 分支與主分支互相合併過不只一次，請再合併一次主分支並回報)".to_string()
            } else {
                let (shown, rest) = wefton_foundation::git_path::display_list(&params.files);
                let rest = rest + params.unnamed;
                if rest == 0 {
                    shown.join(", ")
                } else {
                    format!(
                        "{}; and {rest} more (list them all after merging with `{list}`)",
                        shown.join(", ")
                    )
                }
            };
            let branch = tasks
                .machine_store()
                .get("projects", &task.project_id)
                .ok()
                .flatten()
                .and_then(|row| {
                    wefton_feature_ports::main_ref::effective_branch_name(
                        wefton_feature_ports::main_ref::stored_main_ref(&row.fields)
                            .ok()
                            .flatten(),
                    )
                    .ok()
                })
                .unwrap_or_else(|| "main".to_owned());
            let zh_branch = wefton_feature_ports::main_ref::zh_branch(&branch);
            format!(
                "Join task {task_id} with the project's {branch} {target}: merge {target} into your branch; these files conflict: {files}; keep the purpose of both sides; change nothing else; run the CHECKS; report the merge commit. / 請將任務 {task_id} 與專案{zh_branch} {target} 合併：把 {target} 合併進你的分支；以下檔案衝突：{files}；保留兩邊的目的；其餘一字不改；執行 CHECKS；回報合併提交。"
            )
        }
        None if kind == "reset" => format!(
            "Main was set back; take your own commits over to the present main {target}, run the checks and report the new tip / 主分支已退回；請將自己的提交移至目前的主分支 {target}，完成檢查後回報新提交。"
        ),
        None => format!(
            "Restack task {task_id} onto target {target} (replacing approved range {old_base}..{reviewed}). Rebase onto {target}, verify checks, and report the new tip. / 請將任務 {task_id} 重新疊加至目標 {target}（取代原審查範圍 {old_base}..{reviewed}），完成檢查後回報新提交。"
        ),
    };
    let mut body = BTreeMap::new();
    body.insert(
        "kind".into(),
        JsonValue::String(
            if join.is_some() {
                "join_request"
            } else {
                "restack_request"
            }
            .into(),
        ),
    );
    body.insert("task".into(), JsonValue::String(task_id.to_string()));
    body.insert("oldBase".into(), JsonValue::String(old_base.to_string()));
    body.insert("reviewed".into(), JsonValue::String(reviewed.to_string()));
    body.insert("target".into(), JsonValue::String(target.to_string()));
    body.insert("text".into(), JsonValue::String(text));

    let envelope = create_envelope(EnvelopeInput {
        message_id: Some(request_id.clone()),
        project_id: task.project_id.clone(),
        from: from_agent.clone(),
        to: assignee.clone(),
        message_type: MessageType::Question,
        body,
        idempotency_key: idem.clone(),
        task_id: Some(task_id.to_string()),
        thread_id: None,
        response_required: Some(true),
        priority: Some(MessagePriority::High),
        context_policy: None,
        correlation_id: None,
    })?;
    let msg_fields = crate::msg_send::message_fields(&envelope, next_seq, &now_iso);

    let mut run_fields = BTreeMap::new();
    run_fields.insert("runId".into(), JsonValue::String(run_id.clone()));
    run_fields.insert("requestId".into(), JsonValue::String(idem));
    run_fields.insert(
        "projectId".into(),
        JsonValue::String(task.project_id.clone()),
    );
    run_fields.insert("agentId".into(), JsonValue::String(assignee.clone()));
    run_fields.insert("actor".into(), JsonValue::String(actor.to_string()));
    run_fields.insert("from".into(), JsonValue::String(from_agent));
    run_fields.insert("status".into(), JsonValue::String("queued".into()));
    run_fields.insert("step".into(), JsonValue::String("queued".into()));
    run_fields.insert("taskId".into(), JsonValue::String(task_id.to_string()));
    run_fields.insert(
        "requestMessageId".into(),
        JsonValue::String(request_id.clone()),
    );
    run_fields.insert("write".into(), JsonValue::Bool(true));
    run_fields.insert("taskAssign".into(), JsonValue::Bool(false));

    let mut restack = BTreeMap::new();
    restack.insert("id".into(), JsonValue::String(request_id.clone()));
    restack.insert("runId".into(), JsonValue::String(run_id.clone()));
    restack.insert("runRowId".into(), JsonValue::String(run_row_id.clone()));
    restack.insert("task".into(), JsonValue::String(task_id.to_string()));
    restack.insert("oldBase".into(), JsonValue::String(old_base.to_string()));
    restack.insert("reviewed".into(), JsonValue::String(reviewed.to_string()));
    restack.insert("target".into(), JsonValue::String(target.to_string()));
    restack.insert("state".into(), JsonValue::String("pending".into()));
    restack.insert("kind".into(), JsonValue::String(kind.into()));
    if let Some(params) = &join
        && !params.reviewer.trim().is_empty()
    {
        restack.insert(
            "reviewer".into(),
            JsonValue::String(params.reviewer.clone()),
        );
    }

    let mut updated_task = stored.clone();
    put(
        &mut updated_task.fields,
        "restack",
        JsonValue::Object(restack),
    );
    if join.is_some() {
        put(
            &mut updated_task.fields,
            "joins",
            JsonValue::Number(JsonNumber::Unsigned(joins.saturating_add(1))),
        );
    }
    put(&mut updated_task.fields, "restackScope", JsonValue::Null);
    bind_reset(&mut updated_task.fields);
    put(
        &mut updated_task.fields,
        "state",
        JsonValue::String("IN_PROGRESS".into()),
    );
    put(
        &mut updated_task.fields,
        "updatedAt",
        JsonValue::String(now_iso),
    );

    let mut changes = Vec::with_capacity(4);
    if let Some(mut seq_rec) = counter {
        seq_rec.fields.insert(
            "seq".into(),
            JsonValue::Number(JsonNumber::Unsigned(next_seq)),
        );
        changes.push(AuditedChange::Replace {
            collection: "message-sequences".into(),
            record: seq_rec,
        });
    } else {
        changes.push(AuditedChange::Insert {
            collection: "message-sequences".into(),
            record: InsertRecord {
                id: task.project_id.clone(),
                fields: BTreeMap::from([(
                    "seq".into(),
                    JsonValue::Number(JsonNumber::Unsigned(next_seq)),
                )]),
            },
        });
    }
    changes.push(AuditedChange::Insert {
        collection: "messages".into(),
        record: InsertRecord {
            id: request_id.clone(),
            fields: msg_fields,
        },
    });
    if let Some(mut existing_run) = store.get("runs", &run_row_id)? {
        existing_run.fields = run_fields;
        changes.push(AuditedChange::Replace {
            collection: "runs".into(),
            record: existing_run,
        });
    } else {
        changes.push(AuditedChange::Insert {
            collection: "runs".into(),
            record: InsertRecord {
                id: run_row_id,
                fields: run_fields,
            },
        });
    }
    changes.push(AuditedChange::Replace {
        collection: TASKS.into(),
        record: updated_task.clone(),
    });

    updated_task.version += 1;
    let record = decode_record(&updated_task)?;
    let mut data = BTreeMap::new();
    data.insert("request".into(), JsonValue::String(request_id.clone()));
    data.insert("runId".into(), JsonValue::String(run_id.clone()));
    data.insert("target".into(), JsonValue::String(target.to_string()));
    data.insert("assignee".into(), JsonValue::String(assignee.clone()));
    let audit = task_audit(
        actor,
        "task.restack",
        &record,
        &JsonValue::Object(data),
        None,
    )?;
    store.commit_audited_at_head(&changes, &[audit])?;
    let mut out = BTreeMap::new();
    out.insert("task".into(), JsonValue::String(task_id.to_string()));
    out.insert("state".into(), JsonValue::String("pending".into()));
    out.insert("assignee".into(), JsonValue::String(assignee));
    out.insert("message".into(), JsonValue::String(request_id));
    out.insert("runId".into(), JsonValue::String(run_id));
    if join.is_some() {
        out.insert("kind".into(), JsonValue::String("join".into()));
        out.insert(
            "joins".into(),
            JsonValue::Number(JsonNumber::Unsigned(joins.saturating_add(1))),
        );
    }
    Ok(JsonValue::Object(out))
}

/// Build and verify the canonical `RestackScope` when a worker reports a
/// pending restack. Proves target ancestry. A reset needs a full review and
/// therefore has no delta scope.
#[cfg(windows)]
pub(super) fn build_restack_scope(
    _: &TaskLifecycle,
    _: &StoredRecord,
    _: &BTreeMap<String, JsonValue>,
    _: &str,
) -> Result<Option<RestackScope>, wefton_feature_ports::CheckError> {
    Err(wefton_feature_ports::CheckError::refused(
        "windows",
        refuse(
            "restack_git_unavailable",
            "Verified candidate ancestry unavailable".into(),
        ),
    ))
}
#[cfg(windows)]
// gitrepo-reviewed: build_join_report
pub(super) fn build_join_report(
    _: &TaskLifecycle,
    _: &StoredRecord,
    _: &BTreeMap<String, JsonValue>,
    _: &str,
) -> Result<JoinReport, wefton_feature_ports::CheckError> {
    Err(wefton_feature_ports::CheckError::refused(
        "windows",
        refuse(
            "restack_git_unavailable",
            "Verified candidate ancestry unavailable".into(),
        ),
    ))
}
// Windows cannot count parents without git, so the octopus refusal is
// Linux-only, like the rest of join verification.
#[cfg(windows)]
// gitrepo-reviewed: check_report_parents
pub(super) fn check_report_parents(
    _: &TaskLifecycle,
    _: &StoredRecord,
    _: &str,
) -> Result<(), wefton_feature_ports::CheckError> {
    Ok(())
}
/// True when the pending restack row is a join (merge main in) rather than a rebase.
pub(super) fn is_join(restack: &BTreeMap<String, JsonValue>) -> bool {
    str_field(restack, "kind") == Some("join")
}

/// The task's reviews with the selected PASS moved to the join merge tip:
/// `reviewedOid` becomes the merge commit and the row binds the new report
/// revision, so freshness stays `fresh` at the new tip. `None` when there is
/// no PASS to carry (then the join still needs its review).
pub(super) fn carried_join_reviews(
    fields: &BTreeMap<String, JsonValue>,
    new_tip: &str,
    next_revision: u64,
) -> Option<JsonValue> {
    let selected = wefton_feature_ports::review_freshness::selected_pass(fields)?;
    let id = match selected.get("id") {
        Some(JsonValue::String(id)) if !id.trim().is_empty() => id.clone(),
        _ => return None,
    };
    let Some(JsonValue::Array(reviews)) = fields.get("reviews") else {
        return None;
    };
    let mut carried = Vec::with_capacity(reviews.len());
    for review in reviews {
        let JsonValue::Object(row) = review else {
            carried.push(review.clone());
            continue;
        };
        if row.get("id") != Some(&JsonValue::String(id.clone())) {
            carried.push(review.clone());
            continue;
        }
        let mut moved = row.clone();
        moved.insert("reviewedOid".into(), JsonValue::String(new_tip.to_string()));
        moved.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(next_revision)),
        );
        moved.insert("joinCarried".into(), JsonValue::Bool(true));
        carried.push(JsonValue::Object(moved));
    }
    Some(JsonValue::Array(carried))
}

/// What the host verified about a reported join merge: the shape of the
/// tip and its parents. Lists and diffs are never carried here; the one
/// derivation works them out from the ids whenever they are needed.
#[cfg_attr(windows, allow(dead_code))]
pub(super) struct JoinReport {
    /// The worker resolved nothing by hand: the remerge diff is empty.
    pub empty: bool,
    /// Too big or unreadable: judge the merge as a normal review.
    pub truncated: bool,
    /// The reported tip is linear (the worker rebased): the row demotes
    /// to an ordinary rebase restack with an ordinary review.
    pub linear: bool,
    /// The second parent: the main commit the worker joined with.
    pub p2: String,
    /// The main commit the tip was actually built on: the verified fork
    /// for a linear tip, else the second parent.
    pub base: String,
}

#[cfg(not(windows))]
fn join_query(
    git: &dyn wefton_execution_ports::process::GitRunPort,
    worktree: &std::path::Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, wefton_feature_ports::CheckError> {
    let args = join_git_args(args);
    let out = git.run_git(worktree, &args, &BTreeMap::new(), None, whose)?;
    if out.exit_code != 0 {
        return Err(wefton_feature_ports::CheckError::Machine(refuse(
            "restack_scope_incomplete",
            "Cannot establish the full restack scope".into(),
        )));
    }
    Ok(out.stdout)
}

fn join_commit_exists(
    git: &dyn wefton_execution_ports::process::GitRunPort,
    worktree: &std::path::Path,
    oid: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    let spec = format!("{oid}^{{commit}}");
    let args = join_git_args(&["rev-parse", "--verify", "--quiet", &spec]);
    let out = git.run_git(worktree, &args, &BTreeMap::new(), None, whose)?;
    match out.exit_code {
        0 => {
            let text = String::from_utf8(out.stdout).map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "git rev-parse --verify returned non-utf8 output".to_string(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("restack_git_failed".to_string()),
                )]),
            })?;
            if text.trim().eq_ignore_ascii_case(oid) {
                Ok(true)
            } else {
                Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "git rev-parse --verify returned unexpected commit".to_string(),
                    details: BTreeMap::from([(
                        "reason".to_string(),
                        JsonValue::String("restack_git_failed".to_string()),
                    )]),
                })
            }
        }
        1 => Ok(false),
        code => Err(WeftonError {
            code: ErrorCode::IoError,
            message: format!("git rev-parse --verify exited with {code}"),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("restack_git_failed".to_string()),
            )]),
        }),
    }
}

fn join_is_ancestor(
    git: &dyn wefton_execution_ports::process::GitRunPort,
    worktree: &std::path::Path,
    ancestor: &str,
    head: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    let args = join_git_args(&["merge-base", "--is-ancestor", ancestor, head]);
    let out = git.run_git(worktree, &args, &BTreeMap::new(), None, whose)?;
    match out.exit_code {
        0 => Ok(true),
        1 => Ok(false),
        code => Err(WeftonError {
            code: ErrorCode::IoError,
            message: format!("git merge-base --is-ancestor exited with {code}"),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("restack_git_failed".to_string()),
            )]),
        }),
    }
}

/// Verify a reported join merge: exactly two parents, the first the passed
/// commit (or the seat's own follow-up on it), the second the main commit
/// of the join request (or a later commit the project's main really has).
/// A linear tip is verified as an ordinary restack instead. Refusals name
/// the redo command; anything unverifiable but harmless degrades to a
/// normal (unscoped) review instead of refusing.
#[cfg(not(windows))]
pub(super) fn build_join_report(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    restack: &BTreeMap<String, JsonValue>,
    new_tip: &str,
) -> Result<JoinReport, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    let (Some(old_base), Some(old_tip), Some(target)) = (
        str_field(restack, "oldBase"),
        str_field(restack, "reviewed"),
        str_field(restack, "target"),
    ) else {
        return Err(CheckError::refused(
            restack,
            refuse(
                "restack_scope_incomplete",
                "stored restack metadata is incomplete / 儲存的重新疊加中繼資料不完整".into(),
            ),
        ));
    };
    if !is_oid(old_base) || !is_oid(old_tip) || !is_oid(target) || !is_oid(new_tip) {
        return Err(CheckError::refused(
            restack,
            refuse(
                "restack_scope_incomplete",
                "restack endpoints must be full commit ids / 重新疊加端點必須為完整提交編號".into(),
            ),
        ));
    }
    if old_tip == new_tip {
        return Err(CheckError::refused(
            new_tip,
            refuse(
                "restack_tip_unchanged",
                "restack report must produce a new commit descended from the target / 重新疊加回報必須產生繼承目標的新提交".into(),
            ),
        ));
    }
    // The seat's own line starts at the last verified join tip when this
    // report supersedes one, else at the passed commit.
    let base = join_tip(restack)
        .filter(|tip| is_oid(tip))
        .unwrap_or(old_tip);
    let Some(git) = tasks.git.as_deref() else {
        return Err(CheckError::Machine(refuse(
            "restack_git_unavailable",
            "git runner unavailable to verify restack ancestry / 無法使用 Git 驗證重新疊加祖先關係"
                .into(),
        )));
    };
    let worktree = worker_worktree(tasks, stored)?.ok_or_else(|| {
        CheckError::refused(
            stored,
            refuse(
                "restack_worktree_missing",
                "worker worktree missing for restack verification / 找不到工人工作區以驗證重新疊加"
                    .into(),
            ),
        )
    })?;
    // "Main really has it" is answered by the project's own repository,
    // never by the worker's refs, which the worker may move at will.
    let (main_repo, resolved_main) = project_main_repo(tasks, git, stored)?;
    let main_ref = resolved_main.reference.as_str();
    let main_branch = resolved_main.branch.as_str();
    let main_zh = wefton_feature_ports::main_ref::zh_branch(main_branch);
    let verified = project_verified(tasks, stored)?;
    let whose = project_repair(
        tasks,
        stored,
        wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
            &worktree, verified, &main_repo,
        ),
        &main_repo,
    )?;
    let old_tip_word = wefton_foundation::next_command::quote(old_tip);
    let target_word = wefton_foundation::next_command::quote(target);
    let parents = join_query(
        git,
        &worktree,
        &["rev-list", "--parents", "-n", "1", new_tip],
        &whose,
    )?;
    let Ok(parents) = String::from_utf8(parents) else {
        return Err(CheckError::Machine(refuse(
            "restack_scope_incomplete",
            "Cannot establish the full restack scope".into(),
        )));
    };
    let parents: Vec<&str> = parents.split_whitespace().collect();
    if parents.is_empty() || parents.iter().any(|p| !is_oid(p)) {
        return Err(CheckError::Machine(refuse(
            "restack_scope_incomplete",
            "Cannot establish the full restack scope".into(),
        )));
    }
    let [_, p1, p2] = parents.as_slice() else {
        if parents.len() == 2 {
            // A linear tip after a join request: the worker rebased instead
            // of merging. The row demotes to an ordinary rebase restack.
            // The worker may have rebased onto a newer main than requested:
            // the verified fork is the base the tip was actually built on.
            let base = join_actual_base(
                git,
                &worktree,
                &main_repo,
                main_ref,
                main_branch,
                target,
                new_tip,
                &whose,
            )
            .unwrap_or_else(|| target.to_string());
            return Ok(JoinReport {
                empty: false,
                truncated: false,
                linear: true,
                p2: base.clone(),
                base,
            });
        }
        return Err(CheckError::refused(
            &parents.len(),
            refuse(
                "join_octopus",
                format!(
                    "join report {new_tip} must be a two-parent merge of the passed commit {old_tip} and {main_branch} {target}; redo it with `git fetch origin && git branch -f join-backup && git reset --hard {old_tip_word} && git merge {target_word}` / 合併回報 {new_tip} 必須是通過提交 {old_tip} 與{main_zh} {target} 的雙親合併；請用 `git fetch origin && git branch -f join-backup && git reset --hard {old_tip_word} && git merge {target_word}` 重做"
                ),
            ),
        ));
    };
    // The seat's own follow-up commits on the passed tip ride along openly:
    // their files are named first and their diff is shown. Anything else
    // as a first parent is refused with the redo command.
    let own_extra = *p1 != old_tip && *p1 != base;
    if own_extra {
        let follows_base = join_is_ancestor(git, &worktree, base, p1, &whose)?;
        let on_main = join_commit_exists(git, &main_repo, p1, &whose)?
            && join_is_ancestor(git, &main_repo, p1, main_ref, &whose)?;
        if !follows_base || on_main {
            return Err(CheckError::refused(
                *p1,
                refuse(
                    "join_wrong_parent",
                    format!(
                        "join report {new_tip} must descend first from the passed commit {old_tip}; redo it with `git fetch origin && git branch -f join-backup && git reset --hard {old_tip_word} && git merge {target_word}` / 合併回報 {new_tip} 的第一親必須是通過的提交 {old_tip}；請用 `git fetch origin && git branch -f join-backup && git reset --hard {old_tip_word} && git merge {target_word}` 重做"
                    ),
                ),
            ));
        }
    }
    if !join_is_ancestor(git, &main_repo, target, main_ref, &whose)? {
        return Err(CheckError::refused(
            target,
            refuse(
                "join_target_not_on_main",
                format!(
                    "join target {target} is not on the project's {main_branch}; the main branch changed, so merge the current {main_branch} instead / 合併目標 {target} 不在專案{main_zh}上；主分支已變更，請改合併目前的{main_zh}"
                ),
            ),
        ));
    }
    if *p2 != target {
        let p2_in_main = join_commit_exists(git, &main_repo, p2, &whose)?;
        let onward = p2_in_main && join_is_ancestor(git, &main_repo, target, p2, &whose)?;
        let on_main = p2_in_main && join_is_ancestor(git, &main_repo, p2, main_ref, &whose)?;
        if !onward || !on_main {
            let p1_word = wefton_foundation::next_command::quote(p1);
            return Err(CheckError::refused(
                *p2,
                refuse(
                    "join_foreign_merge",
                    format!(
                        "join report {new_tip} merges {p2}, which is not the project's {main_branch} at {target}; redo it with `git fetch origin && git reset --hard {p1_word} && git merge {target_word}` / 合併回報 {new_tip} 合併的 {p2} 不是專案{main_zh} {target}；請用 `git fetch origin && git reset --hard {p1_word} && git merge {target_word}` 重做"
                    ),
                ),
            ));
        }
    }
    if !join_commit_exists(git, &worktree, target, &whose)?
        || !join_is_ancestor(git, &worktree, target, new_tip, &whose)?
    {
        return Err(CheckError::refused(
            new_tip,
            refuse(
                "restack_target_not_ancestor",
                format!(
                    "restacked tip {new_tip} does not descend from requested target {target} / 重新疊加尖端 {new_tip} 未繼承目標提交 {target}"
                ),
            ),
        ));
    }
    // The parents check out; the one derivation says whether the worker
    // resolved anything by hand. It degrades to a normal review on any
    // size or failure; nothing it reads is stored. A report superseding a
    // verified join derives the seat's own side against the passed commit
    // and the asked main, never against the passed commit alone.
    let derived = wefton_execution_ports::join_scope::derive_join(
        git,
        &worktree,
        wefton_execution_ports::join_scope::JoinDerive {
            reviewed: old_tip,
            asked_main: Some(target),
            own_base: join_tip(restack),
            p1,
            p2,
            tip: new_tip,
        },
        &whose,
    );
    Ok(JoinReport {
        empty: derived.empty,
        truncated: derived.truncated,
        linear: false,
        p2: p2.to_string(),
        base: p2.to_string(),
    })
}

/// Two parents or none: a reported commit with more than two parents is
/// refused for every task, with the command that merges the same parents
/// one at a time. Join rows never reach here; their own refusal names the
/// join redo instead. Unreadable tips are not refused: the guards before
/// the report already confirmed a commit the seat stands at.
#[cfg(not(windows))]
pub(super) fn check_report_parents(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    new_tip: &str,
) -> Result<(), wefton_feature_ports::CheckError> {
    let (Some(git), Some(worktree), Some(main_repo)) = (
        tasks.git.as_deref(),
        worker_worktree(tasks, stored)?,
        project_repo(tasks, stored)?,
    ) else {
        return Ok(());
    };
    let verified = project_verified(tasks, stored)?;
    let whose = project_repair(
        tasks,
        stored,
        wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
            &worktree, verified, &main_repo,
        ),
        &main_repo,
    )?;
    let Ok(out) = git.run_git(
        &worktree,
        &join_git_args(&["rev-list", "--parents", "-n", "1", new_tip]),
        &BTreeMap::new(),
        None,
        &whose,
    ) else {
        return Ok(());
    };
    if out.exit_code != 0 {
        return Ok(());
    }
    let text = String::from_utf8(out.stdout).unwrap_or_default();
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() <= 3 || parts.iter().skip(1).any(|parent| !is_oid(parent)) {
        return Ok(());
    }
    let mut redo = format!("git reset --hard {}", parts[1]);
    for parent in parts.iter().skip(2) {
        redo.push_str(&format!(" && git merge {parent}"));
    }
    Err(wefton_feature_ports::CheckError::refused(
        &parts.len(),
        refuse(
            "report_octopus",
            format!(
                "report {new_tip} has {} parents; merge them one at a time with `{redo}` and report the last merge / 回報 {new_tip} 有 {} 個親提交；請用 `{redo}` 逐一合併後回報最後的合併",
                parts.len() - 1,
                parts.len() - 1,
            ),
        ),
    ))
}

/// The main-side commit a linear tip was actually built on: the fork
/// with the seat's main, moved forward along the project's own main
/// only. Anything unproven keeps the requested target: the fork must
/// descend from the requested target and sit on main, both proven in
/// the project's repository, never trusting the seat's refs.
#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
fn join_actual_base(
    git: &dyn wefton_execution_ports::process::GitRunPort,
    worktree: &std::path::Path,
    main_repo: &std::path::Path,
    main_ref: &str,
    main_branch: &str,
    target: &str,
    new_tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let mut fork = None;
    let origin_ref = format!("origin/{main_branch}");
    for candidate in [origin_ref.as_str(), main_branch, main_ref] {
        let Ok(out) = git.run_git(
            worktree,
            &join_git_args(&["merge-base", new_tip, candidate]),
            &BTreeMap::new(),
            None,
            whose,
        ) else {
            continue;
        };
        if out.exit_code != 0 {
            continue;
        }
        let oid = String::from_utf8(out.stdout).ok()?;
        let oid = oid.trim();
        if is_oid(oid) {
            fork = Some(oid.to_string());
            break;
        }
    }
    let fork = fork?;
    if fork == target {
        return None;
    }
    if !join_commit_exists(git, main_repo, &fork, whose).ok()? {
        return None;
    }
    if !join_is_ancestor(git, main_repo, target, &fork, whose).ok()? {
        return None;
    }
    if !join_is_ancestor(git, main_repo, &fork, main_ref, whose).ok()? {
        return None;
    }
    Some(fork)
}

#[cfg(not(windows))]
pub(super) fn build_restack_scope(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    restack: &BTreeMap<String, JsonValue>,
    new_tip: &str,
) -> Result<Option<RestackScope>, wefton_feature_ports::CheckError> {
    build_linear_scope(tasks, stored, restack, new_tip)
}

#[cfg(not(windows))]
// gitrepo-reviewed: build_linear_scope
fn build_linear_scope(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    restack: &BTreeMap<String, JsonValue>,
    new_tip: &str,
) -> Result<Option<RestackScope>, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    let (Some(old_base), Some(old_tip), Some(target)) = (
        str_field(restack, "oldBase"),
        str_field(restack, "reviewed"),
        str_field(restack, "target"),
    ) else {
        return Err(CheckError::refused(
            restack,
            refuse(
                "restack_scope_incomplete",
                "stored restack metadata is incomplete / 儲存的重新疊加中繼資料不完整".into(),
            ),
        ));
    };
    if !is_oid(old_base) || !is_oid(old_tip) || !is_oid(target) || !is_oid(new_tip) {
        return Err(CheckError::refused(
            restack,
            refuse(
                "restack_scope_incomplete",
                "restack endpoints must be full commit ids / 重新疊加端點必須為完整提交編號".into(),
            ),
        ));
    }
    if old_tip == new_tip {
        return Err(CheckError::refused(
            new_tip,
            refuse(
                "restack_tip_unchanged",
                "restack report must produce a new commit descended from the target / 重新疊加回報必須產生繼承目標的新提交".into(),
            ),
        ));
    }

    #[cfg(not(windows))]
    let (changed_files, changed_patches, dropped_patches) = {
        let Some(git) = tasks.git.as_deref() else {
            return Err(CheckError::Machine(refuse(
                "restack_git_unavailable",
                "git runner unavailable to verify restack ancestry / 無法使用 Git 驗證重新疊加祖先關係".into(),
            )));
        };
        let worktree = worker_worktree(tasks, stored)?.ok_or_else(|| {
            CheckError::refused(
                stored,
                refuse(
                    "restack_worktree_missing",
                    "worker worktree missing for restack verification / 找不到工人工作區以驗證重新疊加"
                        .into(),
                ),
            )
        })?;
        let main_repo = project_repo(tasks, stored)?.ok_or_else(|| {
            CheckError::refused(
                stored,
                refuse(
                    "restack_git_unavailable",
                    "project repository unavailable to verify the restack / 無法使用專案儲存庫驗證重新疊加"
                        .into(),
                ),
            )
        })?;
        let verified = project_verified(tasks, stored)?;
        let whose = project_repair(
            tasks,
            stored,
            wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                &worktree, verified, &main_repo,
            ),
            &main_repo,
        )?;
        // 1. Prove target ancestry: `git merge-base --is-ancestor <target> <new_tip>`
        if !join_commit_exists(git, &worktree, target, &whose)?
            || !join_is_ancestor(git, &worktree, target, new_tip, &whose)?
        {
            return Err(CheckError::refused(
                new_tip,
                refuse(
                    "restack_target_not_ancestor",
                    format!(
                        "restacked tip {new_tip} does not descend from requested target {target} / 重新疊加尖端 {new_tip} 未繼承目標提交 {target}"
                    ),
                ),
            ));
        }

        if str_field(restack, "kind") == Some("reset") {
            return Ok(None);
        }
        // Compare exact ordered path, mode and blob transitions. Pair only
        // unambiguous positions, retaining both sides of changed patches.
        let incomplete_err = || {
            refuse(
                "restack_scope_incomplete",
                "Cannot establish the full restack scope".into(),
            )
        };
        // The same hardened runner the join verification uses: the
        // seat's settings shape nothing here either.
        let query = |args: &[&str]| -> Result<Vec<u8>, wefton_feature_ports::CheckError> {
            join_query(git, &worktree, args, &whose)
        };
        // The commits of one side with the parent each is compared with.
        let commits = |base: &str,
                       head: &str,
                       whole: bool|
         -> Result<Vec<(String, String)>, wefton_feature_ports::CheckError> {
            if !join_is_ancestor(git, &worktree, base, head, &whose)? {
                return Err(CheckError::refused(&false, incomplete_err()));
            }
            if whole {
                return Ok(vec![(head.to_string(), base.to_string())]);
            }
            let ids = query(&[
                "rev-list",
                "--reverse",
                "--parents",
                &format!("{base}..{head}"),
            ])?;
            let Ok(ids_text) = std::str::from_utf8(&ids) else {
                return Err(CheckError::Machine(incomplete_err()));
            };
            let mut out = Vec::new();
            for line in ids_text.lines() {
                let Some((id, parent)) = line.split_once(' ') else {
                    return Err(CheckError::refused(line, incomplete_err()));
                };
                if !is_oid(id) || !is_oid(parent) || out.len() >= RESTACK_MAX_PATCHES {
                    return Err(CheckError::refused(line, incomplete_err()));
                }
                out.push((id.to_string(), parent.to_string()));
            }
            Ok(out)
        };
        let series = |base: &str,
                      head: &str,
                      whole: bool|
         -> Result<Vec<(String, Vec<u8>)>, wefton_feature_ports::CheckError> {
            let mut out = Vec::new();
            for (id, parent) in commits(base, head, whole)? {
                let raw = query(&[
                    "diff-tree",
                    "--no-commit-id",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "-r",
                    "-z",
                    &parent,
                    &id,
                    "--",
                ])?;
                if raw.len() > 1_048_576 {
                    return Err(CheckError::refused(&raw.len(), incomplete_err()));
                }
                if !raw.is_empty() && raw.last() != Some(&0) {
                    return Err(CheckError::Machine(incomplete_err()));
                }
                out.push((id, raw));
            }
            Ok(out)
        };
        // A side with a merge has no line of patches to pair: then both sides
        // are compared as one whole change.
        let mut whole = false;
        for range in [
            format!("{old_base}..{old_tip}"),
            format!("{target}..{new_tip}"),
        ] {
            whole |= !query(&["rev-list", "--min-parents=2", "--max-count=1", &range])?.is_empty();
        }
        let old = series(old_base, old_tip, whole)?;
        let new = series(target, new_tip, whole)?;
        // Paths deleted from the series count even when absent at both new endpoints.
        let mut paths = std::collections::BTreeSet::new();
        // A raw record is `:modes blobs status`, NUL, path, NUL.
        let mut touch = |raw: &[u8]| -> Result<(), wefton_feature_ports::CheckError> {
            for path in raw.split(|b| *b == 0).skip(1).step_by(2) {
                let Ok(path) = std::str::from_utf8(path) else {
                    return Err(CheckError::refused(path, incomplete_err()));
                };
                paths.insert(path.to_owned());
                if paths.len() > RESTACK_MAX_FILES {
                    return Err(CheckError::refused(&paths.len(), incomplete_err()));
                }
            }
            Ok(())
        };
        let mut dropped_patches = Vec::new();
        let mut changed_patches = Vec::new();
        for i in 0..old.len().max(new.len()) {
            if let (Some(a), Some(b)) = (old.get(i), new.get(i))
                && a.1 == b.1
            {
                continue;
            }
            if let Some((id, raw)) = old.get(i) {
                dropped_patches.push(id.clone());
                touch(raw)?;
            }
            if let Some((id, raw)) = new.get(i) {
                changed_patches.push(id.clone());
                touch(raw)?;
            }
        }
        let changed_files = paths.into_iter().collect();
        (changed_files, changed_patches, dropped_patches)
    };

    let scope = RestackScope::new(
        old_base.to_string(),
        old_tip.to_string(),
        target.to_string(),
        new_tip.to_string(),
        true,
        changed_files,
        changed_patches,
        dropped_patches,
    );
    if !scope.verify() {
        return Err(CheckError::refused(
            &false,
            refuse(
                "restack_scope_incomplete",
                "restack scope failed verification / 重新疊加範圍驗證失敗".into(),
            ),
        ));
    }
    Ok(Some(scope))
}

#[cfg(not(windows))]
fn worker_worktree(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
) -> Result<Option<std::path::PathBuf>, WeftonError> {
    let Some(assignee) = str_field(&stored.fields, "assignee") else {
        return Ok(None);
    };
    let Some(agent) = tasks._state.store().get("agents", assignee)? else {
        return Ok(None);
    };
    Ok(["worktree", "worktreePath"]
        .into_iter()
        .find_map(|key| str_field(&agent.fields, key))
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute()))
}

/// The project's own repository: the only place that knows what the main
/// branch really has. Read from the machine-wide projects row, never from
/// the worker's seat.
pub(super) fn project_repo(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
) -> Result<Option<std::path::PathBuf>, WeftonError> {
    let Some(project) = str_field(&stored.fields, "projectId") else {
        return Ok(None);
    };
    let Some(row) = tasks.machine_store().get("projects", project)? else {
        return Ok(None);
    };
    Ok(str_field(&row.fields, "repo")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute()))
}

/// The project row's verified git folder, if the row names one. Read from the
/// same machine-wide projects row as [`project_repo`].
pub(super) fn project_verified(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
) -> Result<Option<wefton_foundation::git_repo::VerifiedGitFolder>, WeftonError> {
    let Some(project) = str_field(&stored.fields, "projectId") else {
        return Ok(None);
    };
    let Some(row) = tasks.machine_store().get("projects", project)? else {
        return Ok(None);
    };
    Ok(wefton_foundation::git_repo::VerifiedGitFolder::from_row(
        &row.fields,
    ))
}

pub(super) fn project_repair(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    whose: wefton_foundation::git_repo::GitRepo,
    repo: &std::path::Path,
) -> Result<wefton_foundation::git_repo::GitRepo, WeftonError> {
    let Some(project) = str_field(&stored.fields, "projectId") else {
        return Ok(whose);
    };
    let machine = tasks.machine_store();
    let Some(row) = machine.get("projects", project)? else {
        return Ok(whose);
    };
    Ok(super::with_project_repair(whose, machine, &row, repo))
}

// gitrepo-reviewed: work_still_on_current_main
fn work_still_on_current_main(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
) -> Result<bool, WeftonError> {
    use wefton_feature_ports::main_ref::{WorkOnMain, classify_task_landing};
    let Some(git) = tasks.git.as_deref() else {
        return Ok(false);
    };
    if project_repo(tasks, stored)?.is_none() {
        return Ok(false);
    }
    let (repo, resolved) =
        wefton_feature_ports::CheckError::into_result(project_main_repo(tasks, git, stored))?;
    let verified = project_verified(tasks, stored)?;
    let whose = project_repair(
        tasks,
        stored,
        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &repo),
        &repo,
    )?;
    Ok(classify_task_landing(
        stored,
        &resolved.oid,
        |id| tasks._state.store().get("integration-batches", id),
        |a, b| {
            Ok(join_commit_exists(git, &repo, a, &whose)?
                && join_is_ancestor(git, &repo, a, b, &whose)?)
        },
        |_| Ok(None),
    )? == WorkOnMain::Current)
}

/// The project's own repository and resolved main branch: the only place that
/// knows what the main branch really has. Read from the machine-wide projects
/// row, never from the worker's seat.
// gitrepo-reviewed: project_main_repo
fn project_main_repo(
    tasks: &TaskLifecycle,
    git: &dyn wefton_execution_ports::process::GitRunPort,
    stored: &StoredRecord,
) -> Result<
    (
        std::path::PathBuf,
        wefton_feature_ports::main_ref::ResolvedMain,
    ),
    wefton_feature_ports::CheckError,
> {
    use wefton_feature_ports::CheckError;
    let unavailable = || {
        CheckError::refused(
            stored,
            refuse(
                "restack_git_unavailable",
                "project repository unavailable to verify the join / 無法使用專案儲存庫驗證合併"
                    .into(),
            ),
        )
    };
    let Some(repo) = project_repo(tasks, stored)? else {
        return Err(unavailable());
    };
    let Some(project) = str_field(&stored.fields, "projectId") else {
        return Err(unavailable());
    };
    let Some(row) = tasks.machine_store().get("projects", project)? else {
        return Err(unavailable());
    };
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let whose = super::with_project_repair(
        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &repo),
        tasks.machine_store(),
        &row,
        &repo,
    );
    let resolved = wefton_feature_ports::main_ref::resolve_project_row_main(&row, |reference| {
        let sym = git.run_git(
            &repo,
            &join_git_args(&["symbolic-ref", "--quiet", reference]),
            &BTreeMap::new(),
            None,
            &whose,
        )?;
        if sym.exit_code == 0 {
            return Ok(None);
        }
        if sym.exit_code != 1 {
            return Err(refuse(
                "restack_git_failed",
                format!("git symbolic-ref {reference} exited {}", sym.exit_code),
            ));
        }
        let rev = format!("{reference}^{{commit}}");
        let out = git.run_git(
            &repo,
            &join_git_args(&["rev-parse", "--verify", "--quiet", &rev]),
            &BTreeMap::new(),
            None,
            &whose,
        )?;
        if out.exit_code == 1 {
            return Ok(None);
        }
        if out.exit_code != 0 {
            return Err(refuse(
                "restack_git_failed",
                format!("git rev-parse {rev} exited {}", out.exit_code),
            ));
        }
        let oid = String::from_utf8(out.stdout)
            .ok()
            .map(|s| s.trim().to_owned());
        Ok(oid.filter(|value| wefton_feature_ports::main_ref::is_commit_oid(value)))
    })
    .map_err(CheckError::Machine)?;
    Ok((repo, resolved))
}

#[cfg(test)]
mod join_carry_tests {
    use super::*;

    fn fields_with(reviews: JsonValue, revision: u64) -> BTreeMap<String, JsonValue> {
        BTreeMap::from([
            ("reviews".into(), reviews),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            ),
        ])
    }

    #[test]
    fn carried_join_reviews_moves_the_pass_to_the_merge_tip() {
        let tip = "a".repeat(40);
        let fields = fields_with(
            JsonValue::Array(vec![
                JsonValue::Object(BTreeMap::from([
                    ("id".into(), JsonValue::String("old".into())),
                    ("verdict".into(), JsonValue::String("FAIL".into())),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ])),
                JsonValue::Object(BTreeMap::from([
                    ("id".into(), JsonValue::String("pass-1".into())),
                    ("verdict".into(), JsonValue::String("PASS".into())),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("reviewedOid".into(), JsonValue::String("b".repeat(40))),
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("agent_r".into()),
                    ),
                ])),
            ]),
            1,
        );
        let carried = carried_join_reviews(&fields, &tip, 2).expect("carried");
        let JsonValue::Array(rows) = carried else {
            panic!("reviews must stay an array");
        };
        assert_eq!(rows.len(), 2);
        let JsonValue::Object(moved) = &rows[1] else {
            panic!("pass row must stay an object");
        };
        assert_eq!(
            moved.get("reviewedOid"),
            Some(&JsonValue::String(tip.clone()))
        );
        assert_eq!(
            moved.get("reportRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
        );
        assert_eq!(moved.get("joinCarried"), Some(&JsonValue::Bool(true)));
        // Freshness at the new tip is fresh: the PASS holds.
        let mut held = fields.clone();
        held.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(2)),
        );
        held.insert("reviews".into(), JsonValue::Array(rows));
        held.insert("tip".into(), JsonValue::String(tip.clone()));
        let freshness = wefton_feature_ports::review_freshness::compare(&held, Some(&tip));
        assert_eq!(freshness.state(), "fresh");
    }

    #[test]
    fn carried_join_reviews_needs_a_pass() {
        let fields = fields_with(JsonValue::Array(vec![]), 1);
        assert!(carried_join_reviews(&fields, &"a".repeat(40), 2).is_none());
    }
}
