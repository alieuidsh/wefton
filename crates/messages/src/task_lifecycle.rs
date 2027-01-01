use crate::msg_send::message_time as task_time;

mod brief_scope;
mod close_gate;
mod codec;
mod dead_ends_forget;
mod dispatch;
pub use dispatch::{charge_turn_budget, check_turn_budget, configured_task_budget};
pub(crate) mod flow;
mod leader_plan;
pub use leader_plan::review_of as review_for_tier;
pub mod loopguard;
mod n01_audit;
mod precheck_barrier;
mod report_guard;
mod restack;
mod worker_reply;
mod write_paths;

pub use brief_scope::read_note;
#[cfg(target_os = "linux")]
pub use report_guard::expected_branch as assigned_worktree_branch;
#[cfg(windows)]
pub use report_guard::native::{
    CandidateCollectionError, CandidateLease, CandidateScope, CandidateWitness, NativeReportGit,
    full_claim, set_native_report_git,
};
pub use wefton_foundation::sha256_hex;
pub use wefton_task_rules::task_authority::{next_owner_epoch, owner_epoch, owner_fenced};
pub use worker_reply::{
    AdmittedDirective, ReplyQuestion, ReportScope, WorkerReply, bounded_worker_reply,
    claims_nothing_to_commit, classify_worker_reply, complete_report_tip, question_or_blocker_line,
    reply_question_kind, report_field, with_read_tip,
};

pub use codec::state_text;
use codec::*;
pub use flow::project_mod_snapshot;
pub use flow::project_round_limit;
use flow::*;
pub(crate) use flow::{check_pass, check_required, finish_answer, project_check_policy};
pub use flow::{
    create_brief_task, finish_resolution, fixed_review_tip, require_report_checks, set_due,
};
/// Check a stored or supplied ask brief with the same bounds as a task description.
pub fn validate_ask_brief(text: &str) -> Result<(), WeftonError> {
    if text.len() > MAX_DESCRIPTION_CHARS * 4 || text.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(invalid(&format!(
            "description must be at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    wefton_task_rules::brief_cap::validate_brief_text(text)
}

use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_state_ports::store::{RecordReader, StorePort, StoredRecord};

use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

const TASKS: &str = "tasks";

/// The installed Git adapter checks the current main against the exact
/// record being committed. A pending result includes the next operation.
pub enum Landing {
    Nothing,
    Landed,
    Pending(WeftonError),
}

type CheckLanding = fn(
    &dyn StorePort,
    &dyn StorePort,
    &StoredRecord,
    &str,
    &str,
    &str,
) -> Result<Landing, WeftonError>;
static CHECK_LANDING: std::sync::OnceLock<CheckLanding> = std::sync::OnceLock::new();

pub fn install_landing_check(check: CheckLanding) {
    let _ = CHECK_LANDING.set(check);
}

/// Asked before a task is assigned to an agent: the composition that knows the
/// seats puts the agent's folder where the new task starts, or refuses.
/// Arguments: the project's store, root state, clock, project, agent, and the
/// task when it already exists.
pub type SeatStand = fn(
    &dyn wefton_state_ports::store::StorePort,
    &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    &std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    &str,
    &str,
    Option<&str>,
) -> Result<(), WeftonError>;

/// Instructions for this launch only. Reinspect Git on every retry.
pub struct WriterRebase {
    pub main: String,
    pub reason: String,
}

pub type SeatStandLocked = fn(
    &dyn wefton_state_ports::store::StorePort,
    &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    &std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    &str,
    &str,
    Option<&str>,
    &dyn Fn() -> Result<(), WeftonError>,
) -> Result<Option<WriterRebase>, WeftonError>;

static SEAT_STAND: std::sync::OnceLock<SeatStand> = std::sync::OnceLock::new();
static SEAT_STAND_LOCKED: std::sync::OnceLock<SeatStandLocked> = std::sync::OnceLock::new();

/// Set once, by the installed program.
pub fn install_seat_stand(stand: SeatStand, locked: SeatStandLocked) {
    let _ = SEAT_STAND.set(stand);
    let _ = SEAT_STAND_LOCKED.set(locked);
}
#[derive(Debug, Default)]
pub struct DependencyDecision {
    main: Option<String>,
    pub waiting: Vec<String>,
    pub closed: Vec<String>,
}

impl DependencyDecision {
    pub fn can_start(&self) -> bool {
        self.waiting.is_empty() && self.closed.is_empty()
    }

    pub fn require_start(&self, task_id: &str) -> Result<(), WeftonError> {
        if self.can_start() {
            return Ok(());
        }
        Err(refuse_detail(
            ErrorCode::Conflict,
            format!(
                "Task {task_id} waits for integration of its predecessors / 任務 {task_id} 正等待前置任務整合"
            ),
            "reason",
            JsonValue::String("task_dependencies_held".into()),
        ))
    }
}

fn record_text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn dependency_git(
    repo: &std::path::Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
    let git = DEFAULT_GIT_PORT
        .get()
        .ok_or_else(|| invalid("Git is unavailable for task dependencies"))?;
    let env = [
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
        ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
    ]
    .into();
    git.run_git_with_timeout(
        repo,
        &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        &env,
        std::time::Duration::from_secs(10),
        whose,
    )
}

fn dependency_repo(
    machine: &dyn StorePort,
    project: &str,
) -> Result<std::path::PathBuf, WeftonError> {
    machine
        .get("projects", project)?
        .as_ref()
        .and_then(|row| record_text(row, "repo"))
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| invalid("project repository is unavailable for task dependencies"))
}

/// Give Git the repair command derived from the project row and data root.
pub fn with_project_repair(
    repo: wefton_foundation::git_repo::GitRepo,
    machine: &dyn StorePort,
    row: &StoredRecord,
    path: &std::path::Path,
) -> wefton_foundation::git_repo::GitRepo {
    let Some(data) = machine.data_root() else {
        return repo;
    };
    let actor = record_text(row, "lastHumanOpenedBy")
        .filter(|actor| {
            wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor,
                leader_id: None,
            })
        })
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "human:{}",
                wefton_foundation::fs_probe::env_var_os("USER")
                    .and_then(|value| value.into_string().ok())
                    .or_else(|| wefton_foundation::fs_probe::env_var_os("USERNAME")
                        .and_then(|value| value.into_string().ok()))
                    .unwrap_or_else(|| "op".into())
            )
        });
    repo.with_reopen_command(wefton_foundation::next_command::command(&[
        "project".into(),
        "open".into(),
        "--actor".into(),
        actor,
        "--repo".into(),
        path.to_string_lossy().into_owned(),
        "--data-dir".into(),
        data.to_string_lossy().into_owned(),
    ]))
}

fn commit_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn dependency_tip(
    repo: &std::path::Path,
    reference: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    let head = dependency_git(repo, &["rev-parse", "--verify", reference], whose)?;
    let oid = std::str::from_utf8(&head.stdout).unwrap_or_default().trim();
    if head.exit_code != 0 || !commit_id(oid) {
        return Err(invalid(&format!(
            "could not read {reference} for task dependencies"
        )));
    }
    Ok(oid.to_owned())
}

// gitrepo-reviewed: dependency_main
fn dependency_main(
    machine: &dyn StorePort,
    project: &str,
    repo: &std::path::Path,
) -> Result<wefton_feature_ports::main_ref::ResolvedMain, WeftonError> {
    let row = machine
        .get("projects", project)?
        .ok_or_else(|| invalid("project is unavailable for task dependencies"))?;
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let whose = with_project_repair(
        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, repo),
        machine,
        &row,
        repo,
    );
    wefton_feature_ports::main_ref::resolve_project_row_main(&row, |reference| {
        let out = dependency_git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{reference}^{{commit}}"),
            ],
            &whose,
        )?;
        let oid = std::str::from_utf8(&out.stdout).unwrap_or_default().trim();
        Ok((out.exit_code == 0 && commit_id(oid)).then(|| oid.to_owned()))
    })
}

/// The gate is read from promotion receipts and the current main. A batch
/// can land a rewritten commit, so its promoted tip is an ancestry witness
/// for all its recorded members.
// gitrepo-reviewed: dependency_decision
pub fn dependency_decision(
    machine: &dyn StorePort,
    store: RecordReader<'_>,
    project: &str,
    dependencies: &[String],
) -> Result<DependencyDecision, WeftonError> {
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(invalid("too many task dependencies"));
    }
    let mut decision = DependencyDecision::default();
    let mut main = None;
    for id in dependencies {
        let Some(upstream) = store
            .get(TASKS, id)?
            .filter(|row| field_is(row, "projectId", project))
        else {
            decision.waiting.push(id.clone());
            continue;
        };
        if let Some(batch) = record_text(&upstream, "integratedBatch")
            && let Some(receipt) = store.get("integration-batches", batch)?
            && field_is(&receipt, "projectId", project)
            && field_is(&receipt, "state", "promoted")
            && let Some(JsonValue::Object(bindings)) = receipt.fields.get("publishingMembers")
            && let Some(JsonValue::Array(binding)) = bindings.get(id)
            && binding.get(1) == upstream.fields.get("reportRevision")
            && binding.get(2) == upstream.fields.get("tip")
            && let Some(JsonValue::String(original)) = binding.get(2)
            && commit_id(original)
            && let Some(tip) = record_text(&receipt, "stackedTip").filter(|tip| commit_id(tip))
        {
            if main.is_none() {
                let repo = dependency_repo(machine, project)?;
                let row = machine
                    .get("projects", project)?
                    .ok_or_else(|| invalid("project is unavailable for task dependencies"))?;
                let verified =
                    wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
                let whose = with_project_repair(
                    wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &repo),
                    machine,
                    &row,
                    &repo,
                );
                let head = dependency_main(machine, project, &repo)?.oid;
                main = Some((repo, head, whose));
            }
            if let Some((repo, head, whose)) = &main {
                let contains = |oid| -> Result<bool, WeftonError> {
                    let check =
                        dependency_git(repo, &["merge-base", "--is-ancestor", oid, head], whose)?;
                    Ok(check.exit_code == 0)
                };
                if contains(tip)? || (original != tip && contains(original)?) {
                    continue;
                }
            }
        }
        match record_text(&upstream, "state") {
            Some("DONE" | "CANCELLED" | "FAILED" | "CLOSED") => decision.closed.push(id.clone()),
            _ => decision.waiting.push(id.clone()),
        }
    }
    decision.main = main.map(|(_, head, _)| head);
    Ok(decision)
}

/// The failed batch already pins the writer, revision, base and tip.
/// A copied command cannot return a later report or a new owner.
pub fn current_batch_return(batch: &StoredRecord, task: &StoredRecord) -> bool {
    let Some(JsonValue::Object(snapshot)) = batch.fields.get("snapshot") else {
        return false;
    };
    let Some(JsonValue::Array(members)) = snapshot.get("members") else {
        return false;
    };
    field_is(task, "state", "REPORTED")
        && field_is(batch, "state", "held")
        && field_is(batch, "culpritTask", &task.id)
        && batch.fields.get("projectId") == task.fields.get("projectId")
        && members.len() <= MAX_DEPENDENCIES + 1
        && members.iter().any(|member| {
            let JsonValue::Array(binding) = member else {
                return false;
            };
            binding.first() == Some(&JsonValue::String(task.id.clone()))
                && binding.get(2) == task.fields.get("assignedBase")
                && binding.get(3) == task.fields.get("tip")
                && binding.get(5) == task.fields.get("reportRevision")
                && binding.get(7) == task.fields.get("assignee")
        })
}

fn return_peers(batch: &StoredRecord, task: &str) -> Result<Vec<String>, WeftonError> {
    let peers = arr_strings(&batch.fields, "members")
        .into_iter()
        .filter(|id| id != task)
        .collect::<Vec<_>>();
    if peers.is_empty() || peers.len() > MAX_DEPENDENCIES {
        return Err(invalid("invalid integration return batch"));
    }
    Ok(peers)
}

pub fn task_dependency_decision(
    machine: &dyn StorePort,
    store: RecordReader<'_>,
    task: &StoredRecord,
) -> Result<DependencyDecision, WeftonError> {
    if field_is(task, "state", "IN_PROGRESS")
        && task.fields.contains_key("returnMessage")
        && let Some(id) = record_text(task, "returnBatch")
    {
        let batch = store
            .get("integration-batches", id)?
            .ok_or_else(|| invalid("missing integration return batch"))?;
        let peers = return_peers(&batch, &task.id)?;
        return dependency_decision(
            machine,
            store,
            record_text(task, "projectId").unwrap_or_default(),
            &peers,
        );
    }
    if !field_is(task, "state", "PENDING") {
        return Ok(DependencyDecision::default());
    }
    dependency_decision(
        machine,
        store,
        record_text(task, "projectId").unwrap_or_default(),
        &arr_strings(&task.fields, "dependencies"),
    )
}

pub fn dependency_choice(project: &str, task: &str, upstream: &str) -> String {
    let go_on =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "waive-dependency"])
            .arg(task)
            .flag("depends-on", upstream)
            .flag("project", project)
            .flag_raw("actor", "<actor>");
    let close = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
        .arg(task)
        .arg("--force")
        .flag("project", project)
        .flag_raw("actor", "human:<name>");
    format!(
        "The leader decides: {upstream} closed without reaching main and {task} is waiting. Go on: {go_on}. Close it too: {close} / 請領導者決定：前置任務 {upstream} 未進 main 即已關閉，任務 {task} 正在等待。請用上述命令繼續或關閉。"
    )
}

pub fn dependency_status(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
) -> Result<Vec<(StoredRecord, DependencyDecision)>, WeftonError> {
    let store = state.project_store(project)?;
    let rows = store.list_bounded(
        TASKS,
        &|row| field_is(row, "state", "PENDING"),
        1024,
        100_000,
    )?;
    let wefton_state_ports::store::Bounded::Complete(rows) = rows else {
        return Err(invalid("task dependency scan limit"));
    };
    rows.into_iter()
        .map(|row| {
            let decision =
                task_dependency_decision(state.machine_store(), RecordReader::Store(store), &row)?;
            Ok((row, decision))
        })
        .collect()
}

pub fn dependency_choices(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
) -> Result<Vec<wefton_state_ports::leader_inbox::Notice>, WeftonError> {
    let mut choices = Vec::new();
    for (row, decision) in dependency_status(state, project)? {
        for upstream in decision.closed {
            choices.push(wefton_state_ports::leader_inbox::Notice {
                id: format!("upstream-closed:{}:{upstream}", row.id),
                kind: "upstream_closed".into(),
                agent: record_text(&row, "assignee").unwrap_or_default().to_owned(),
                text: dependency_choice(project, &row.id, &upstream),
                at_ms: 0,
            });
        }
    }
    Ok(choices)
}

/// Queue the notice with its receipt. The store keeps every notice past
/// the page, so every choice is queued with its receipt in one round.
pub fn queue_dependency_choices(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    use wefton_state_ports::leader_inbox::enqueue_payload;
    use wefton_state_ports::store::{AuditedChange, InsertRecord, project_lock::ProjectLock};
    let store = state.project_store(project)?;
    let at_ms = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let _lock = ProjectLock::acquire(store, project)?;
    for mut choice in dependency_choices(state, project)? {
        if store.get("dependency-notices", &choice.id)?.is_some() {
            continue;
        }
        choice.at_ms = u64::try_from(at_ms).unwrap_or(u64::MAX);
        let id = choice.id.clone();
        let Some(inbox) = enqueue_payload(store, project, choice)? else {
            break;
        };
        let receipt = AuditedChange::Insert {
            collection: "dependency-notices".into(),
            record: InsertRecord {
                id,
                fields: BTreeMap::new(),
            },
        };
        store.commit_batch(&[inbox, receipt])?;
    }
    Ok(())
}

/// True only when this call removed an edge. A retry may find no remaining edge.
pub fn waive_dependency(
    tasks: &TaskLifecycle,
    task_id: &str,
    upstream: &str,
    actor: &str,
) -> Result<bool, WeftonError> {
    let project = get_task(tasks, task_id)?.project_id;
    let _lock = project_lock(tasks, &project)?;
    require_leader_or_human(tasks, &project, actor, "task.waive-dependency")?;
    let row = load_stored(tasks, task_id)?;
    let store = tasks._state.store();
    let decision =
        task_dependency_decision(tasks.machine_store(), RecordReader::Store(store), &row)?;
    let mut deps = arr_strings(&row.fields, "dependencies");
    if !deps.iter().any(|dep| dep == upstream) {
        // A waiver writes a new version. A missing, open or unrelated
        // project task cannot be a retry of a successful waiver.
        if row.version > 1
            && upstream != task_id
            && store.get(TASKS, upstream)?.is_some_and(|other| {
                field_is(&other, "projectId", &project)
                    && matches!(
                        record_text(&other, "state"),
                        Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED")
                    )
            })
        {
            return Ok(false);
        }
        return Err(invalid(
            "The named task is not a predecessor. Check the task and --depends-on IDs. / 指定的任務並非前置任務，請確認任務與 --depends-on 編號。",
        ));
    }
    if !decision.closed.iter().any(|dep| dep == upstream) {
        return Err(invalid(
            "Only a closed predecessor that has not reached main can be waived. If it is open, wait for it to reach main; if it closes without reaching main, retry this command. If it has reached main, continue with the dependent task. / 只能豁免已關閉且尚未進入 main 的前置任務。若它仍未關閉，請等待它進入 main；若它關閉時仍未進入 main，請重試此命令。若它已進入 main，請繼續相依任務。",
        ));
    }
    deps.retain(|dep| dep != upstream);
    patch_stored(
        tasks,
        task_id,
        row.version,
        BTreeMap::from([(
            "dependencies".into(),
            JsonValue::Array(deps.into_iter().map(JsonValue::String).collect()),
        )]),
    )?;
    Ok(true)
}

/// Whether the seat stands on this task's carried commit: a hand-over
/// put the old seat's work in its branch, so the first turn starts
/// there instead of at main.
fn carried_tip_for(task: &StoredRecord, seat: &str, tip: &str) -> bool {
    let Some(JsonValue::Object(carried)) = task.fields.get("carriedWork") else {
        return false;
    };
    let state = match carried.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return false,
    };
    if state != "pending" && state != "carried" {
        return false;
    }
    let to = match carried.get("to") {
        Some(JsonValue::String(to)) => to.as_str(),
        _ => return false,
    };
    if to != seat {
        return false;
    }
    matches!(carried.get("carried"), Some(JsonValue::String(sha)) if sha == tip)
}

/// Called under the worker's turn lock, before admission reads the worktree.
/// If preparation stops before the CAS, a new turn repeats it against main.
// gitrepo-reviewed: start_dependent
pub fn start_dependent(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: &std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    check_lock: &dyn Fn() -> Result<(), WeftonError>,
    project: &str,
    seat: &str,
    message: &StoredRecord,
    now: SystemTime,
) -> Result<Option<String>, WeftonError> {
    let Some(task_id) = record_text(message, "task_id") else {
        return Ok(None);
    };
    let store = state.project_store(project)?;
    let returning = |row: &StoredRecord| {
        field_is(row, "state", "IN_PROGRESS") && field_is(row, "returnMessage", &message.id)
    };
    let pending = |row: &StoredRecord| field_is(row, "state", "PENDING") || returning(row);
    if !store.get(TASKS, task_id)?.as_ref().is_some_and(pending) {
        return Ok(None);
    }
    let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
    let Some(task) = store.get(TASKS, task_id)?.filter(pending) else {
        return Ok(None);
    };
    if !field_is(&task, "assignee", seat) || !field_is(&task, "projectId", project) {
        return Err(owner_fenced());
    }
    if returning(&task) {
        task_dependency_decision(state.machine_store(), RecordReader::Store(store), &task)?
            .require_start(task_id)?;
        check_lock()?;
        let manual = if let Some(stand) = SEAT_STAND_LOCKED.get() {
            stand(
                store,
                state,
                clock,
                project,
                seat,
                Some(task_id),
                check_lock,
            )?
        } else {
            None
        };
        check_lock()?;
        let agent = store.get("agents", seat)?.ok_or_else(owner_fenced)?;
        let base = manual
            .as_ref()
            .map(|work| work.main.as_str())
            .or_else(|| record_text(&agent, "base").filter(|oid| commit_id(oid)));
        if let Some(base) = base {
            let repo = dependency_repo(state.machine_store(), project)?;
            if dependency_main(state.machine_store(), project, &repo)?.oid != base {
                return Err(invalid("main changed while restacking the returned work"));
            }
        }
        if let Some(work) = manual {
            use wefton_state_ports::leader_inbox::{Notice, enqueue_payload, tell};
            use wefton_state_ports::store::AuditedChange;
            // Keep the return id until report. A crash before delivery rebuilds
            // the prompt from the seat, without announcing the same base twice.
            if !field_is(&task, "assignedBase", &work.main) {
                let mut updated = task.clone();
                updated
                    .fields
                    .insert("assignedBase".into(), JsonValue::String(work.main.clone()));
                tell(store, || {
                    let mut changes = vec![AuditedChange::Replace {
                        collection: TASKS.into(),
                        record: updated.clone(),
                    }];
                    changes.extend(enqueue_payload(store, project, Notice {
                        id: message.id.clone(),
                        kind: "returned_work".into(),
                        agent: seat.into(),
                        text: format!("{seat} will bring task {task_id} onto main in the original worktree. / {seat} 將在原工作樹把任務 {task_id} 更新到主分支。"),
                        at_ms: now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(u128::from(u64::MAX)) as u64,
                    })?);
                    Ok(changes)
                })?;
            }
            return Ok(Some(format!(
                "main has moved to {}; bring your branch onto it. Preserve your work. / 主分支已移至 {}，請保留原有工作並將分支更新到該提交。\n{}",
                work.main, work.main, work.reason
            )));
        }
        store.update(TASKS, task_id, Some(task.version), &mut |row| {
            if let Some(base) = base {
                row.fields
                    .insert("assignedBase".into(), JsonValue::String(base.into()));
            }
            row.fields.remove("returnMessage");
            Ok(Some(row.clone()))
        })?;
        return Ok(None);
    }
    crate::msg_send::check_assignment(store, message, seat)?;
    let decision =
        task_dependency_decision(state.machine_store(), RecordReader::Store(store), &task)?;
    decision.require_start(task_id)?;
    let agent = store.get("agents", seat)?.ok_or_else(owner_fenced)?;
    if field_is(&agent, "role", "dispatcher") {
        return Ok(None);
    }
    let repo = dependency_repo(state.machine_store(), project)?;
    let base = match decision.main {
        Some(head) => head,
        None => dependency_main(state.machine_store(), project, &repo)?.oid,
    };
    check_lock()?;
    if let Some(stand) = SEAT_STAND_LOCKED.get() {
        stand(
            store,
            state,
            clock,
            project,
            seat,
            Some(task_id),
            check_lock,
        )?;
    }
    if let Some(worktree) = record_text(&agent, "worktree") {
        let worktree = std::path::Path::new(worktree);
        let row = state
            .machine_store()
            .get("projects", project)?
            .ok_or_else(|| invalid("project is unavailable for task dependencies"))?;
        let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
        let whose = with_project_repair(
            wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(worktree, verified, &repo),
            state.machine_store(),
            &row,
            &repo,
        );
        let tip = dependency_tip(worktree, "HEAD", &whose)?;
        if tip != base && !carried_tip_for(&task, seat, &tip) {
            return Err(invalid("the worker's worktree does not stand at main"));
        }
    }
    if dependency_main(state.machine_store(), project, &repo)?.oid != base {
        return Err(invalid(
            "main changed while preparing the worker's first turn",
        ));
    }
    check_lock()?;
    let at = task_time::format_time(now).ok_or_else(|| invalid("clock time is out of range"))?;
    store.update(TASKS, task_id, Some(task.version), &mut |row| {
        wefton_state_ports::assignee::set_holder(
            &mut row.fields,
            seat,
            JsonValue::String(base.clone()),
            None,
        )?;
        row.fields
            .insert("state".into(), JsonValue::String("ASSIGNED".into()));
        row.fields
            .insert("assignedAt".into(), JsonValue::String(at.clone()));
        row.fields
            .insert("updatedAt".into(), JsonValue::String(at.clone()));
        Ok(Some(row.clone()))
    })?;
    Ok(None)
}

const MAX_DESCRIPTION_CHARS: usize = 10000;
const MAX_CRITERIA: usize = 50;
const MAX_CRITERION_CHARS: usize = 2000;
pub const MAX_DEPENDENCIES: usize = 50;
const MAX_META_CHECKS: usize = 20;
const MAX_CHECK_NAME_CHARS: usize = 40;
const MAX_REPORT_ITEMS: usize = 100;
const DEFAULT_MAX_ATTEMPT: u32 = 3;

/// The `task.report` audit with the report's id as its key: the task
/// commit carries it as an obligation, and a re-report of the same tip
/// finishes it by key when a failure came between. Same bytes every time
/// for the same report, so finishing twice appends once. `task` is the
/// committed record, with the new revision already in it.
fn report_audit_event(
    actor: &str,
    task: &TaskRecord,
    written_label: Option<&str>,
) -> Result<(String, wefton_state_ports::audit::SanitizedAuditEvent), WeftonError> {
    let id = format!("report:{}:{}", task.id, task.report_revision);
    let audit_id = format!("task.report:{id}");
    let key = format!(
        "audit.obligation/{}",
        audit_id
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
    );
    let scope = JsonValue::Object(
        [
            (
                "projectId".into(),
                JsonValue::String(task.project_id.clone()),
            ),
            ("taskId".into(), JsonValue::String(task.id.clone())),
        ]
        .into(),
    );
    let mut data_fields = BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        ("resultId".into(), JsonValue::String(id)),
    ]);
    flow::insert_written_label(&mut data_fields, written_label);
    let data = JsonValue::Object(data_fields);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "task.report",
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok((key, event))
}

#[derive(Clone)]
pub struct TaskLifecycle {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    report_root: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _review: std::sync::Arc<dyn wefton_feature_ports::review::ReviewService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: Option<std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>>,
    #[cfg(any(windows, all(test, target_os = "linux")))]
    native_report_git: Option<std::sync::Arc<dyn report_guard::native::NativeReportGit>>,
    stall_results: bool,
}

impl TaskLifecycle {
    pub fn with_stall_results(mut self) -> Self {
        self.stall_results = cfg!(feature = "stall-zero-c");
        self
    }

    #[cfg(not(windows))]
    pub fn with_git(
        mut self,
        git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ) -> Self {
        self.git = Some(git);
        self
    }

    #[cfg(windows)]
    pub fn with_git(
        self,
        _git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ) -> Self {
        self
    }

    #[cfg(any(windows, all(test, target_os = "linux")))]
    pub fn with_native_report_git(
        mut self,
        git: std::sync::Arc<dyn report_guard::native::NativeReportGit>,
    ) -> Self {
        self.native_report_git = Some(git);
        self
    }

    /// The machine-wide store (projects and other records kept outside any project), also when
    /// this lifecycle is scoped to one project: a project store refuses those collections.
    pub(crate) fn machine_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.report_root.store()
    }

    pub fn with_report_root(
        mut self,
        root: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    ) -> Self {
        self.report_root = root;
        self
    }

    pub(crate) fn scoped(
        &self,
        project_id: &str,
    ) -> Result<TaskLifecycle, wefton_foundation::core_error::WeftonError> {
        Ok(self.with_state(crate::project_scope::scoped_state(
            &self._state,
            project_id,
        )?))
    }

    pub(crate) fn with_state(
        &self,
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    ) -> TaskLifecycle {
        TaskLifecycle {
            _state: state,
            ..self.clone()
        }
    }
}

static DEFAULT_GIT_PORT: std::sync::OnceLock<
    std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
> = std::sync::OnceLock::new();

/// Register the host Git port used to verify assignee tips at task
/// creation (the integrator assignment pin). Called once by the binary.
pub fn set_default_git_port(git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>) {
    let _ = DEFAULT_GIT_PORT.set(git);
}

thread_local! {
    static POST_MOVE_COMMIT_STOP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm the post-commit stop point: the hook runs once, on this
/// thread, the next time a task move commits — right after
/// `commit_batch`, before the move returns. Tests arm a rival write
/// here, so the rival lands after the commit and before the return.
/// Empty outside tests.
#[doc(hidden)]
pub fn arm_post_move_commit_stop(hook: impl FnOnce() + 'static) {
    POST_MOVE_COMMIT_STOP.with(|stop| {
        *stop.borrow_mut() = Some(Box::new(hook));
    });
}

fn fire_post_move_commit_stop() {
    if let Some(hook) = POST_MOVE_COMMIT_STOP.with(|stop| stop.borrow_mut().take()) {
        hook();
    }
}

pub fn task_lifecycle(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _review: std::sync::Arc<dyn wefton_feature_ports::review::ReviewService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::task_lifecycle::TaskLifecycle {
    let tasks = crate::task_lifecycle::TaskLifecycle {
        report_root: _state.clone(),
        _state,
        _agents,
        _review,
        _clock,
        git: DEFAULT_GIT_PORT.get().cloned(),
        #[cfg(any(windows, all(test, target_os = "linux")))]
        native_report_git: None,
        stall_results: false,
    };
    #[cfg(windows)]
    if let Some(owner) = report_guard::native::installed_owner() {
        return tasks.with_native_report_git(owner.clone());
    }
    tasks
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelReason {
    UpstreamFailed,
    UpstreamCancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveSource {
    pub source_id: String,
    pub index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskMeta {
    pub checks: Vec<String>,
    pub task_class: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: String,
    pub project_id: String,
    pub creator: String,
    pub assignee: Option<String>,
    pub directive_source: Option<crate::task_lifecycle::DirectiveSource>,
    pub meta: Option<crate::task_lifecycle::TaskMeta>,
    pub role: Option<String>,
    pub description: String,
    pub brief_sha256: Option<String>,
    pub brief_origin: String,
    pub create_request_id: Option<String>,
    pub acceptance_criteria: Vec<String>,
    pub dependencies: Vec<String>,
    pub state: wefton_contracts::proto_vocab::TaskState,
    pub cancel_reason: Option<crate::task_lifecycle::CancelReason>,
    pub attempt: u32,
    pub max_attempt: u32,
    pub reported_artifacts: Vec<wefton_foundation::core_error::JsonValue>,
    pub reported_checks: Vec<wefton_foundation::core_error::JsonValue>,
    pub checks: Vec<wefton_foundation::core_error::JsonValue>,
    pub runner_evidence: Option<wefton_foundation::core_error::JsonValue>,
    pub summary: Option<String>,
    pub worker_report_failure: Option<String>,
    pub worker_report_message: Option<String>,
    pub worker_turn_replies: Vec<wefton_foundation::core_error::JsonValue>,
    pub created_at: std::time::SystemTime,
    pub updated_at: std::time::SystemTime,
    pub report_revision: u64,
    pub blocked: bool,
    pub close_note: Option<String>,
    pub returned_patch_ref: Option<String>,
    pub skills: Vec<String>,
    pub loopguard: crate::task_lifecycle::loopguard::LoopguardState,
    /// The task row's version this record was decoded from: after a
    /// move, the version the move wrote, so the caller chains its next
    /// write on it without reading the row again.
    pub version: u64,
}

/// What dropping a task did: dropped now, or already closed before
/// (FAILED, CANCELLED, or a second drop), in which case nothing
/// changed.
#[derive(Debug, Clone, PartialEq)]
pub struct DropOutcome {
    pub record: TaskRecord,
    pub already_closed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskCreateRequest {
    pub tier: Option<String>,
    pub project_id: String,
    pub actor: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub dependencies: Vec<String>,
    pub assignee_agent_id: Option<String>,
    pub directive_source: Option<crate::task_lifecycle::DirectiveSource>,
    pub meta: Option<crate::task_lifecycle::TaskMeta>,
    /// Per-task turn budget override; `None` means the loop-guard default.
    pub hops_max: Option<u32>,
    /// The chosen mod the task records when it starts; `None` records the built-in default.
    pub mod_snapshot: Option<wefton_foundation::core_error::JsonValue>,
}

pub fn create_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _request: &crate::task_lifecycle::TaskCreateRequest,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    flow::create_task(_tasks, _request)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectiveTaskResult {
    pub created: bool,
    pub task: crate::task_lifecycle::TaskRecord,
}

pub fn create_task_for_directive(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _request: &crate::task_lifecycle::TaskCreateRequest,
) -> Result<crate::task_lifecycle::DirectiveTaskResult, wefton_foundation::core_error::WeftonError>
{
    flow::create_task_for_directive(_tasks, _request, "legacy")
}

pub fn get_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    codec::get_task(_tasks, _task_id)
}

pub fn list_tasks(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _project_id: &str,
) -> Result<Vec<crate::task_lifecycle::TaskRecord>, wefton_foundation::core_error::WeftonError> {
    codec::list_tasks(_tasks, _project_id)
}

/// The commit `seat`'s work on a task starts from: every way of giving a task
/// an assignee writes this next to it. The same seat again (a rework, a retry,
/// given back) keeps the commit it started from.
pub fn assignment_base(
    tasks: &TaskLifecycle,
    project_id: &str,
    task_id: &str,
    seat: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    if let Some(task) = tasks._state.store().get("tasks", task_id)? {
        if field_is(&task, "state", "PENDING") {
            return Ok(JsonValue::Null);
        }
        if wefton_feature_ports::review_freshness::repair_return_tip(&task.fields).is_some()
            && !field_is(&task, "assignee", seat)
        {
            // Seat preparation uses the returned commit. The review and
            // integration baseline still covers the full task's changes.
            flow::creation_base_tip(tasks, project_id, Some(seat), Some(task_id))?;
            return Ok(task
                .fields
                .get("assignedBase")
                .cloned()
                .unwrap_or(JsonValue::Null));
        }
        if field_is(&task, "assignee", seat)
            && let Some(base @ JsonValue::String(_)) = task.fields.get("assignedBase")
        {
            return Ok(base.clone());
        }
    }
    Ok(
        flow::creation_base_tip(tasks, project_id, Some(seat), Some(task_id))?
            .map_or(JsonValue::Null, JsonValue::String),
    )
}

/// Give a task to another seat, releasing a held FAIL on its swap round:
/// the seat is brought to where it may work, then the seat move, the swap
/// marker, the owner epoch, and the swap round are written in one commit, so a
/// retry sees either everything or nothing. The epoch moves only when the seat
/// actually changes; handing back to the same seat only rewrites the marker.
/// Returns the name under which the earlier worker's commits were brought into
/// the new seat, if they were.
pub fn hand_to_seat(
    tasks: &TaskLifecycle,
    project_id: &str,
    task_id: &str,
    seat: &str,
    marker: &wefton_feature_ports::messages::SwapMarker,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let base = assignment_base(tasks, project_id, task_id, seat)?;
    let store = tasks._state.store();
    let earlier = store.get("agents", seat)?.and_then(|agent| {
        let Some(JsonValue::Object(note)) = agent.fields.get("folderMoved") else {
            return None;
        };
        match (note.get("task"), note.get("earlier")) {
            (Some(JsonValue::String(task)), Some(JsonValue::String(name))) if task == task_id => {
                Some(name.clone())
            }
            _ => None,
        }
    });
    store.update("tasks", task_id, None, &mut |record| {
        let previous = opt_field(&record.fields, "assignee").filter(|old| old != seat);
        let moved =
            !matches!(record.fields.get("assignee"), Some(JsonValue::String(old)) if old == seat);
        wefton_state_ports::assignee::set_holder(&mut record.fields, seat, base.clone(), None)?;
        record.fields.insert(
            "reworkWorkerSwappedFrom".into(),
            JsonValue::String(marker.from.clone()),
        );
        record.fields.insert(
            "reworkWorkerSwapRound".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                u64::from(marker.swap_round),
            )),
        );
        record.fields.insert(
            "reworkWorkerSwapReviewId".into(),
            JsonValue::String(marker.review_id.clone()),
        );
        match &earlier {
            Some(name) => {
                record.fields.insert(
                    "reworkWorkerSwapEarlier".into(),
                    JsonValue::String(name.clone()),
                );
            }
            None => {
                record.fields.remove("reworkWorkerSwapEarlier");
            }
        }
        record.fields.remove("reworkWorkerSwapUnavailable");
        // A FAIL can leave a retired worker's report on hold. The
        // successful swap is the first time a live seat can take it.
        if previous.as_deref() == Some(marker.from.as_str())
            && field_is(record, "state", "REPORTED")
            && field_is(record, "lastReworkReviewId", &marker.review_id)
            && record.fields.get("lastReworkRound") == record.fields.get("reworkWorkerSwapRound")
        {
            put_state(tasks, &mut record.fields, "IN_PROGRESS")?;
            record.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(marker.swap_round),
                )),
            );
        }
        if moved {
            record.fields.insert(
                "ownerEpoch".into(),
                next_owner_epoch(record.fields.get("ownerEpoch"))?,
            );
            if let Some(previous) = previous {
                wefton_state_ports::reminders::record_handover(
                    &mut record.fields,
                    &previous,
                    &stamp(tasks)?,
                );
            }
        }
        Ok(Some(record.clone()))
    })?;
    Ok(earlier)
}

/// `expected_version` fences the move the way `handover_task`'s
/// does; `None` keeps the caller's own reads out of the fence. The
/// returned record carries the version the move wrote.
pub fn delegate_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
    expected_version: Option<u64>,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    wefton_state_ports::store::again_on_conflict(_tasks._state.store(), |attempt| {
        flow::delegate_task(
            _tasks,
            _task_id,
            _actor,
            _agent_id,
            attempt,
            expected_version,
        )
    })
}

/// The hand-over's checks without the move: authorize and validate
/// before mutating any carry record, so a refused hand-over changes
/// nothing.
pub fn authorize_handover(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    flow::authorize_handover(_tasks, _task_id, _actor, _agent_id)
}

/// Gives a task to another seat (`wefton task hand-over`): the one explicit
/// move for assigned work. An ask moves assigned work only to the seat that
/// holds it; work with no assignee yet it gives to a worker seat when a
/// person or the live leader asks, or the host carries out a DISPATCH line.
/// `expected_version` fences the move: when set, the row loaded
/// under the move's own lock must still stand at that version, or the
/// move refuses with the carry's clash and writes nothing. A read of
/// the caller's own before the call cannot fence it. The returned
/// record carries the version the move wrote.
pub fn handover_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _agent_id: &str,
    expected_version: Option<u64>,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    wefton_state_ports::store::again_on_conflict(_tasks._state.store(), |attempt| {
        flow::handover_task(
            _tasks,
            _task_id,
            _actor,
            _agent_id,
            attempt,
            expected_version,
        )
    })
    .map_err(|mut error| {
        if let Some(task) = _tasks._state.store().get(TASKS, _task_id).ok().flatten()
            && let Some(project) = record_text(&task, "projectId")
        {
            let words = if let Some(JsonValue::String(held)) = error.details.get("missingSeatTask") {
                Some(vec!["task", "close", held.as_str(), "--force", "--drop", "--reason", "missing-seat-work", "--project", project, "--actor", _actor])
            } else if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "seat_unreadable") {
                Some(vec!["agent", "retire", _agent_id, "--project", project, "--actor", _actor])
            } else { None };
            if let Some(words) = words {
                let words = words.into_iter().map(str::to_owned).collect::<Vec<_>>();
                error.message.push_str(&format!("; to discard the affected work or retire the seat, run `{}`", wefton_foundation::next_command::command(&words)));
            }
        }
        error
    })
}

/// The reporter of the stored report when the task no longer belongs to
/// that seat: an ask moved it after the report and the assignee never filed
/// one. `None` when the task has no report, the assignee filed it, or the
/// present assignment came from an explicit `task hand-over` (the leader
/// knows that move). Rows written before the reporter was recorded fall
/// back to the move history (see `history_reporter`).
pub fn moved_after_report(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Option<String> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let revision = match fields.get("reportRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).unwrap_or(0),
        _ => 0,
    };
    if revision == 0 {
        return None;
    }
    let assignee = match fields.get("assignee") {
        Some(JsonValue::String(assignee)) => assignee.as_str(),
        _ => "",
    };
    let reporter = match fields.get("reportedBy") {
        Some(JsonValue::String(reporter)) if !reporter.is_empty() => reporter.clone(),
        _ => history_reporter(fields, assignee)?,
    };
    if reporter == assignee {
        return None;
    }
    if matches!(
        fields.get("reworkWorkerSwappedFrom"),
        Some(JsonValue::String(from)) if from == &reporter
    ) {
        return None;
    }
    if let Some(JsonValue::Array(history)) = fields.get("handovers")
        && let Some(JsonValue::Object(last)) = history.last()
        && matches!(last.get("requestId"), Some(JsonValue::String(id)) if id.starts_with("handover:"))
        && matches!(last.get("toSeat"), Some(JsonValue::String(seat)) if seat == assignee)
    {
        return None;
    }
    Some(reporter)
}

/// The seat an old row's report belongs to: the newest move that brought
/// the task to its present assignee names the seat it was taken from.
/// Explicit `task hand-over` moves are skipped here (the assignment they
/// made is excluded by the caller); after several quiet moves this names
/// the latest victim, which is all an old row can still say.
fn history_reporter(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    assignee: &str,
) -> Option<String> {
    use wefton_foundation::core_error::JsonValue;
    let JsonValue::Array(history) = fields.get("handovers")? else {
        return None;
    };
    history.iter().rev().find_map(|entry| {
        let JsonValue::Object(entry) = entry else {
            return None;
        };
        let to = match entry.get("toSeat") {
            Some(JsonValue::String(to)) => to,
            _ => return None,
        };
        if to != assignee {
            return None;
        }
        if matches!(entry.get("requestId"), Some(JsonValue::String(id)) if id.starts_with("handover:"))
        {
            return None;
        }
        match entry.get("fromSeat") {
            Some(JsonValue::String(from)) if !from.is_empty() && from != assignee => {
                Some(from.clone())
            }
            _ => None,
        }
    })
}

/// Record the launch-scoped write set on a freshly created task (see
/// `write_paths::set_declared_paths`).
pub fn set_task_declared_paths(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _paths: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    write_paths::set_declared_paths(_tasks, _task_id, _paths)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlan {
    pub seat: String,
    pub tier: String,
    pub review: String,
    pub reviewer: String,
    pub skills: Vec<String>,
}

pub fn dispatch_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    plan: DispatchPlan,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::dispatch_task(tasks, task_id, actor, plan.clone(), attempt)
    })
}

/// Write the review plan of a task the leader gave out itself. `false`: not a
/// task the leader's own plan applies to.
pub fn leader_plan(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    tier: Option<&str>,
) -> Result<bool, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        leader_plan::plan(tasks, task_id, actor, tier, attempt)
    })
}

pub fn return_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reasons: &str,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::return_task(tasks, task_id, actor, reasons, attempt)
    })
}

pub fn leader_return_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reason: &str,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::leader_return_task(tasks, task_id, actor, reason, None, attempt)
    })
}

pub type PrepareRepairReturn<'a> = dyn Fn(&str, &str) -> Result<(), WeftonError> + 'a;

pub struct RepairReturn<'a> {
    pub seat: Option<&'a str>,
    pub before_repair: bool,
    pub prepare: &'a PrepareRepairReturn<'a>,
}

pub fn leader_return_repair(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reason: &str,
    repair: &RepairReturn<'_>,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::leader_return_task(tasks, task_id, actor, reason, Some(repair), attempt)
    })
}

pub fn seats_needed(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    needs: Vec<(String, u32)>,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::seats_needed(
            tasks,
            task_id,
            actor,
            needs.clone(),
            None,
            Vec::new(),
            attempt,
        )
    })
}

pub fn seats_needed_with_plan(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    needs: Vec<(String, u32)>,
    tier: Option<String>,
    proposals: Vec<wefton_foundation::core_error::JsonValue>,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dispatch::seats_needed(
            tasks,
            task_id,
            actor,
            needs.clone(),
            tier.clone(),
            proposals.clone(),
            attempt,
        )
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskReportRequest {
    pub actor: String,
    pub artifacts: Vec<wefton_foundation::core_error::JsonValue>,
    pub checks: Vec<wefton_foundation::core_error::JsonValue>,
    pub summary: Option<String>,
    /// The report line's label as written when it differs from the reported
    /// task id: an accepted mistype or row label. `None` for the exact id.
    /// It travels as this typed value to the audit; it is never appended to
    /// the summary and never parsed back out of it.
    pub written_label: Option<String>,
}

/// Identifies a partial report in a reply bound to this task. A mistyped
/// label is accepted under `scope`, like [`classify_worker_reply`]: only
/// when the exact id fails and the typo rule holds.
pub fn partial_report_reply_status(
    reply: &str,
    task_id: &str,
    scope: ReportScope,
) -> Option<&'static str> {
    if let Some(payload) = flow::directive_report_payload(reply, task_id) {
        return flow::partial_status(payload);
    }
    let line = flow::report_line(reply)?;
    let label = worker_reply::line_label(line)?;
    if !worker_reply::typo_accepted(label, task_id, scope) {
        return None;
    }
    flow::partial_status(line.split_once(':').map(|(_, after)| after.trim())?)
}

pub fn report_task_at_epoch_checked(
    tasks: &TaskLifecycle,
    id: &str,
    request: &TaskReportRequest,
    epoch: u64,
    commit: Option<wefton_feature_ports::messages::WorkerReportCommit<'_>>,
    source: Option<wefton_feature_ports::launch_judge::ReportRun<'_>>,
) -> Result<wefton_feature_ports::FilingOutcome<TaskRecord>, WeftonError> {
    wefton_feature_ports::CheckError::into_outcome(flow::report_task_checked(
        tasks, id, request, epoch, commit, source,
    ))
}

pub fn report_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _request: &crate::task_lifecycle::TaskReportRequest,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    report_task_at_epoch(_tasks, _task_id, _request, 0)
}

/// See [`flow::seat_commit_state`].
pub(crate) fn seat_commit_state(
    tasks: &TaskLifecycle,
    task_id: &str,
) -> Result<
    wefton_feature_ports::messages::SeatCommitState,
    wefton_foundation::core_error::WeftonError,
> {
    flow::seat_commit_state(tasks, task_id)
}

/// See [`flow::own_new_commit`].
pub(crate) fn own_new_commit(
    tasks: &TaskLifecycle,
    task_id: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    flow::own_new_commit(tasks, task_id)
}

pub fn report_task_at_epoch(
    tasks: &TaskLifecycle,
    id: &str,
    request: &TaskReportRequest,
    epoch: u64,
) -> Result<TaskRecord, WeftonError> {
    report_task_at_epoch_from(tasks, id, request, epoch, None)
}

pub fn report_task_at_epoch_from(
    tasks: &TaskLifecycle,
    id: &str,
    request: &TaskReportRequest,
    epoch: u64,
    source: Option<wefton_feature_ports::launch_judge::ReportRun<'_>>,
) -> Result<TaskRecord, WeftonError> {
    wefton_feature_ports::CheckError::into_result(flow::report_task_checked(
        tasks, id, request, epoch, None, source,
    ))
}

/// Request a same-owner restack of a reported row onto a new main target.
pub fn request_restack(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    old_base: &str,
    reviewed: &str,
    target: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let row = tasks
        ._state
        .store()
        .get("tasks", task_id)?
        .ok_or_else(|| codec::invalid("missing task"))?;
    let Some(JsonValue::String(project)) = row.fields.get("projectId") else {
        return Err(codec::invalid("missing project"));
    };
    wefton_state_ports::store::project_command(tasks._state.store(), project, false, || {
        restack::request_restack(tasks, task_id, actor, old_base, reviewed, target, false)
    })
}

pub fn cancel_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    flow::cancel_task(_tasks, _task_id, _actor)
}

pub fn drop_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _reason: &str,
    mut completion: impl FnMut() -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError>,
) -> Result<crate::task_lifecycle::DropOutcome, wefton_foundation::core_error::WeftonError> {
    wefton_state_ports::store::again_on_conflict(_tasks._state.store(), |attempt| {
        flow::drop_task(_tasks, _task_id, _actor, _reason, &mut completion, attempt)
    })
}

pub fn close_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _reason: Option<&str>,
    _force: bool,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    close_task_with_cleanup(
        _tasks,
        _task_id,
        _actor,
        _reason,
        _force,
        None,
        |git_cleanup| git_cleanup.run(),
    )
}

pub struct CloseGitCleanup<'a> {
    _tasks: &'a TaskLifecycle,
    #[cfg(windows)]
    candidate: Option<CandidateWitness>,
}

pub struct CloseGitCleanupDone(());

impl CloseGitCleanup<'_> {
    pub fn run(self) -> Result<CloseGitCleanupDone, WeftonError> {
        #[cfg(windows)]
        if let Some(candidate) = &self.candidate {
            report_guard::native::cleanup(self._tasks, candidate)?;
        }
        Ok(CloseGitCleanupDone(()))
    }
}

pub fn close_task_with_cleanup(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reason: Option<&str>,
    force: bool,
    waive_reason: Option<&str>,
    cleanup: impl FnMut(CloseGitCleanup<'_>) -> Result<CloseGitCleanupDone, WeftonError>,
) -> Result<TaskRecord, WeftonError> {
    flow::close_task_extra(
        tasks,
        task_id,
        actor,
        reason,
        force,
        waive_reason,
        None,
        cleanup,
        &[],
    )
}

/// Close a task and commit caller-prepared changes in the SAME audited
/// transaction as the close itself (used for the completion ledger anchor:
/// a failed commit writes neither the close nor the anchor).
#[allow(clippy::too_many_arguments)]
pub fn close_task_with_cleanup_changes(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reason: Option<&str>,
    force: bool,
    waive_reason: Option<&str>,
    answer_seat: Option<&str>,
    cleanup: impl FnMut(CloseGitCleanup<'_>) -> Result<CloseGitCleanupDone, WeftonError>,
    extra_changes: &[wefton_state_ports::store::AuditedChange],
) -> Result<TaskRecord, WeftonError> {
    flow::close_task_extra(
        tasks,
        task_id,
        actor,
        reason,
        force,
        waive_reason,
        answer_seat,
        cleanup,
        extra_changes,
    )
}

pub fn authorize_close(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    close_gate::authorize_close(_tasks, _task_id, _actor)
}

pub fn set_task_blocked(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _blocked: bool,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    wefton_state_ports::store::again_on_conflict(_tasks._state.store(), |attempt| {
        flow::set_task_blocked(_tasks, _task_id, _actor, _blocked, attempt)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadEndForgetRequest {
    pub actor: String,
    pub text: Option<String>,
    pub index: Option<u32>,
}

pub fn forget_dead_end(
    tasks: &TaskLifecycle,
    task_id: &str,
    request: &DeadEndForgetRequest,
) -> Result<TaskRecord, WeftonError> {
    wefton_state_ports::store::again_on_conflict(tasks._state.store(), |attempt| {
        dead_ends_forget::forget_dead_end(tasks, task_id, request, attempt)
    })
}

pub use restack::request_join as request_join_under_project_lock;
pub use restack::request_restack as request_restack_under_project_lock;
/// A worker assignment retains the dispatched brief and its acceptance list.
pub fn create_dispatch_task(
    tasks: &TaskLifecycle,
    mut request: TaskCreateRequest,
) -> Result<DirectiveTaskResult, WeftonError> {
    request.acceptance_criteria = parse_task_brief(request.description.as_bytes())?
        .acceptance
        .into_iter()
        .map(str::to_owned)
        .collect();
    flow::create_task_for_directive(tasks, &request, "dispatch")
}

/// Check the task store's criterion length as well as the brief grammar.
/// Planning must not admit an assignment the task service cannot insert.
pub fn parse_task_brief(
    bytes: &[u8],
) -> Result<wefton_task_rules::brief_hash::ParsedBrief<'_>, WeftonError> {
    let brief = wefton_task_rules::brief_hash::parse_brief_bytes(bytes)?;
    if brief
        .acceptance
        .iter()
        .any(|item| item.chars().count() > MAX_CRITERION_CHARS)
    {
        return Err(refuse_detail(
            ErrorCode::InvalidInput,
            format!(
                "Each acceptance item must be at most {MAX_CRITERION_CHARS} characters / 每項驗收條件最多 {MAX_CRITERION_CHARS} 個字元"
            ),
            "reason",
            JsonValue::String("brief_acceptance_item_too_long".into()),
        ));
    }
    Ok(brief)
}

/// The task a reply's report line names, the line found by the one rule for
/// report lines.
pub fn report_line_task(reply: &str) -> Option<&str> {
    flow::report_line(reply)?
        .strip_prefix("TASK_REPORT ")?
        .trim_start_matches([' ', '\t'])
        .split([':', ' '])
        .next()
        .filter(|task| !task.is_empty())
}

/// Researcher reports require the exact task and a final directive, with
/// the same typography and example exclusions as worker reports.
pub fn final_report_payload<'a>(reply: &'a str, task_id: &str) -> Option<&'a str> {
    let last = reply.lines().rev().find(|line| !line.trim().is_empty())?;
    let line = flow::report_line(reply)?;
    if !std::ptr::eq(line, worker_reply::report_line_text(last)) {
        return None;
    }
    // Keep the original punctuation of an unwrapped report.
    last.trim()
        .strip_prefix("TASK_REPORT ")
        .or_else(|| line.strip_prefix("TASK_REPORT "))?
        .trim_start()
        .strip_prefix(task_id)?
        .strip_prefix(':')
        .map(str::trim)
}
