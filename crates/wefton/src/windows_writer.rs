use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use wefton_contracts::{
    platform_records::BackendSpawnRequest, platform_tree_records::ProcessTreeIdentity,
};
use wefton_foundation::{
    core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError},
    core_ids::validate_id,
};
use wefton_isolation_backends::win_mxc_retained::WindowsWorkspaceLease;
use wefton_messages::task_lifecycle::CandidateScope;
use wefton_projects::worktree_alloc::win_allocation::{
    WriterAllocation, directory_key, read_allocation,
};
use wefton_state_ports::store::{
    AdvisoryLock, InsertRecord, StatePorts, StoredRecord, default_lock_options,
};

const TABLE: &str = "windows-writer-runs";

pub(super) fn refused() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message:
            "The retained Windows writer could not be verified / 無法驗證受監督的 Windows 寫入者"
                .into(),
        details: [("reason".into(), text("win_writer_handoff_unconfirmed"))].into(),
    }
}

/// A `pending` writer run whose launch never closed is abandoned once no install process lives.
fn abandoned(holder: &wefton_artifacts::native_lease::InstallHolder) -> Result<(), WeftonError> {
    let (reason, message) = match holder() {
        Ok(None) => return Ok(()),
        Ok(Some(pid)) => (
            "win_writer_run_live",
            format!(
                "a process of this install is still running (process {pid}), so the agent's unfinished writer run cannot be proven ended; launch again after it ends / 此安裝仍有程序在執行（程序 {pid}），無法證明代理未完成的寫入執行已結束；請在它結束後再啟動"
            ),
        ),
        Err(cause) => (
            "win_writer_run_unknown",
            format!(
                "cannot tell whether the agent's previous writer run still runs: {} / 無法判斷代理的上一個寫入執行是否仍在執行",
                cause.message
            ),
        ),
    };
    Err(WeftonError {
        code: ErrorCode::Conflict,
        message,
        details: [("reason".into(), text(reason))].into(),
    })
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(super) fn string<'a>(row: &'a StoredRecord, field: &str) -> Result<&'a str, WeftonError> {
    match row.fields.get(field) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value),
        _ => Err(refused()),
    }
}

pub(super) fn number(row: &StoredRecord, field: &str) -> Result<u64, WeftonError> {
    match row.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Ok(*n),
        _ => Err(refused()),
    }
}

pub(super) fn lock(
    state: &dyn StatePorts,
    scope: &CandidateScope,
    end: Instant,
) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    scope.candidate_ref()?;
    let mut opts = default_lock_options();
    opts.timeout = opts
        .timeout
        .min(end.saturating_duration_since(Instant::now()));
    if opts.timeout.is_zero() {
        return Err(refused());
    }
    let path = PathBuf::from(format!("locks/windows-writer-{}.lock", scope.agent_id));
    state
        .project_store(&scope.project_id)?
        .acquire_file_lock(&path, &opts)
}

fn task(
    state: &dyn StatePorts,
    project: &str,
    agent: &str,
    id: &str,
) -> Result<StoredRecord, WeftonError> {
    validate_id(project)?;
    validate_id(agent)?;
    validate_id(id)?;
    let row = state
        .project_store(project)?
        .get("tasks", id)?
        .ok_or_else(refused)?;
    if string(&row, "projectId")? != project || string(&row, "assignee")? != agent {
        return Err(refused());
    }
    Ok(row)
}

fn current_allocation(
    state: &dyn StatePorts,
    scope: &CandidateScope,
    path: &str,
) -> Result<WriterAllocation, WeftonError> {
    let project = state
        .store()
        .get("projects", &scope.project_id)?
        .ok_or_else(refused)?;
    let worker = state
        .project_store(&scope.project_id)?
        .get("agents", &scope.agent_id)?
        .ok_or_else(refused)?;
    if string(&worker, "role")? != "worker" || string(&worker, "projectId")? != scope.project_id {
        return Err(refused());
    }
    let fs = state.filesystem();
    let registered = string(&worker, "worktree")?;
    let allocation = read_allocation(state, &scope.project_id, registered)?;
    let Some((mapped_work, true)) = fs.probe_path(Path::new(path))? else {
        return Err(refused());
    };
    let Some((mapped_repo, true)) = fs.probe_path(Path::new(string(&project, "repo")?))? else {
        return Err(refused());
    };
    let launch_pin = fs.checked_path(Path::new(path), false)?;
    launch_pin.check()?;
    launch_pin.check_parents()?;
    if Path::new(&allocation.path) != mapped_work
        || Path::new(&allocation.repository) != mapped_repo
        || directory_key(&launch_pin.identity().ok_or_else(refused)?)? != allocation.root
    {
        return Err(refused());
    }
    Ok(allocation)
}

fn json_number(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn replacement_allowed(
    old: &StoredRecord,
    old_task: &StoredRecord,
    scope: &CandidateScope,
    verify_fail: impl FnOnce(&StoredRecord, u64, &str) -> Result<bool, WeftonError>,
) -> Result<bool, WeftonError> {
    let old_revision = number(old, "revision")?;
    let old_task_id = string(old, "task")?;
    let state = string(old_task, "state")?;
    let task_revision = number(old_task, "reportRevision")?;
    if state == "REPORTED" {
        return Ok(false);
    }
    if task_revision < old_revision || matches!(state, "DONE" | "CANCELLED") {
        return Ok(true);
    }
    if state != "IN_PROGRESS"
        || task_revision.checked_add(1) != Some(scope.report_revision)
        || old_task_id != scope.task_id
    {
        return Ok(false);
    }
    let Some(JsonValue::Object(witness)) = old_task.fields.get("winCandidate") else {
        return Ok(false);
    };
    let field = |key: &str| match witness.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let base = string(old, "base")?;
    let repo = string(old, "integration")?;
    let epoch = number(old, "epoch")?;
    let tip = string(old_task, "tip")?;
    if field("projectId") != Some(scope.project_id.as_str())
        || field("agentId") != Some(scope.agent_id.as_str())
        || field("taskId") != Some(scope.task_id.as_str())
        || json_number(witness.get("reportRevision")) != Some(task_revision)
        || field("base") != Some(base)
        || field("repoIdentity") != Some(repo)
        || epoch == 0
        || field("ownerEpoch") != Some(epoch.to_string().as_str())
        || field("tip") != Some(tip)
    {
        return Ok(false);
    }
    verify_fail(old_task, task_revision, tip)
}

struct Pending {
    state: Arc<dyn StatePorts>,
    scope: CandidateScope,
    row: StoredRecord,
    previous: Option<StoredRecord>,
    request: BackendSpawnRequest,
}

pub(crate) fn begin(
    state: Arc<dyn StatePorts>,
    request: &BackendSpawnRequest,
    end: Instant,
    holder: &wefton_artifacts::native_lease::InstallHolder,
) -> Result<Arc<dyn WindowsWorkspaceLease>, WeftonError> {
    let work = &request.work;
    let ([task_id], [path]) = (
        work.task_ids.as_slice(),
        request.policy.approved_root_identities.as_slice(),
    ) else {
        return Err(refused());
    };
    let stored = task(state.as_ref(), &work.project_id, &work.agent_id, task_id)?;
    let report_revision = number(&stored, "reportRevision")?
        .checked_add(1)
        .ok_or_else(refused)?;
    let scope = CandidateScope {
        project_id: work.project_id.clone(),
        agent_id: work.agent_id.clone(),
        task_id: task_id.clone(),
        report_revision,
    };
    let _lock = lock(state.as_ref(), &scope, end)?;
    if !matches!(string(&stored, "state")?, "ASSIGNED" | "IN_PROGRESS")
        || task(
            state.as_ref(),
            &scope.project_id,
            &scope.agent_id,
            &scope.task_id,
        )? != stored
        || work.owner_epoch == 0
        || request.scope.os != "windows"
    {
        return Err(refused());
    }
    let allocation = current_allocation(state.as_ref(), &scope, path)?;
    let store = state.project_store(&scope.project_id)?;
    let fields = [
        ("task", text(&scope.task_id)),
        ("revision", num(report_revision)),
        ("stage", text("pending")),
        ("run", text(&work.run_id)),
        ("attempt", text(&work.attempt_id)),
        ("epoch", num(work.owner_epoch)),
        ("root", text(&allocation.root)),
        ("registration", text(&request.request_id)),
        ("path", text(&allocation.path)),
        ("base", text(&allocation.base)),
        ("repository", text(&allocation.repository)),
        ("integration", text(&allocation.integration)),
        ("parent", text(&allocation.parent)),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect::<std::collections::BTreeMap<_, _>>();
    if Instant::now() >= end {
        return Err(refused());
    }
    let previous = store.get(TABLE, &scope.agent_id)?;
    let row = if let Some(old) = &previous {
        if string(old, "stage")? != "closed" {
            abandoned(holder)?;
            if Instant::now() >= end {
                return Err(refused());
            }
            let replaced = store.update(TABLE, &scope.agent_id, Some(old.version), &mut |row| {
                row.fields.clone_from(&fields);
                Ok(Some(row.clone()))
            })?;
            return Ok(Arc::new(Pending {
                state,
                scope,
                row: replaced.value,
                previous,
                request: request.clone(),
            }));
        }
        let old_task = task(
            state.as_ref(),
            &scope.project_id,
            &scope.agent_id,
            string(old, "task")?,
        )?;
        if !replacement_allowed(old, &old_task, &scope, |task, revision, tip| {
            wefton_review::review_record::sealed_fail_matches(store, task, revision, tip)
        })? || Instant::now() >= end
        {
            return Err(refused());
        }
        store
            .update(TABLE, &scope.agent_id, Some(old.version), &mut |row| {
                row.fields.clone_from(&fields);
                Ok(Some(row.clone()))
            })?
            .value
    } else {
        store
            .insert(
                TABLE,
                &InsertRecord {
                    id: scope.agent_id.clone(),
                    fields,
                },
            )?
            .value
    };
    Ok(Arc::new(Pending {
        state,
        scope,
        row,
        previous,
        request: request.clone(),
    }))
}

impl WindowsWorkspaceLease for Pending {
    fn verified_aborted(&self, end: Instant) -> Result<(), WeftonError> {
        let scope = &self.scope;
        let _lock = lock(self.state.as_ref(), scope, end)?;
        let store = self.state.project_store(&scope.project_id)?;
        if store.get(TABLE, &scope.agent_id)?.as_ref() != Some(&self.row) || Instant::now() >= end {
            return Err(refused());
        }
        let version = Some(self.row.version);
        if let Some(previous) = &self.previous {
            store.update(TABLE, &scope.agent_id, version, &mut |row| {
                row.fields.clone_from(&previous.fields);
                Ok(None)
            })?;
        } else {
            store.delete(TABLE, &scope.agent_id, version)?;
        }
        Ok(())
    }

    fn verified_closed(&self, tree: &ProcessTreeIdentity, end: Instant) -> Result<(), WeftonError> {
        let scope = &self.scope;
        let work = &self.request.work;
        if tree.scope != self.request.scope
            || tree.owner_epoch != work.owner_epoch
            || tree.request_id != self.request.request_id
            || tree.root_pid == 0
            || tree.root_start_identity.is_empty()
            || tree.tree_id.is_empty()
        {
            return Err(refused());
        }
        let _lock = lock(self.state.as_ref(), scope, end)?;
        let store = self.state.project_store(&scope.project_id)?;
        let current = store.get(TABLE, &scope.agent_id)?.ok_or_else(refused)?;
        if string(&current, "stage")? == "closed"
            && string(&current, "registration")? == self.request.request_id
            && string(&current, "tree")? == tree.tree_id
        {
            return Ok(());
        }
        if current != self.row || Instant::now() >= end {
            return Err(refused());
        }
        let allocation =
            current_allocation(self.state.as_ref(), scope, string(&self.row, "path")?)?;
        if allocation.root != string(&self.row, "root")? {
            return Err(refused());
        }
        store.update(TABLE, &scope.agent_id, Some(self.row.version), &mut |row| {
            row.fields.insert("stage".into(), text("closed"));
            row.fields.insert("tree".into(), text(&tree.tree_id));
            Ok(Some(row.clone()))
        })?;
        Ok(())
    }
}

pub(super) struct ClosedReceipt {
    pub(super) allocation: WriterAllocation,
    pub(super) row: StoredRecord,
    pub(super) epoch: u64,
}

pub(super) fn verify_witness(
    state: &dyn StatePorts,
    witness: &wefton_messages::task_lifecycle::CandidateWitness,
) -> Result<StoredRecord, WeftonError> {
    let row = closed_row(state, &witness.scope)?;
    if string(&row, "base")? != witness.base
        || string(&row, "integration")? != witness.repo_identity
        || number(&row, "epoch")?.to_string() != witness.owner_epoch
    {
        return Err(refused());
    }
    Ok(row)
}

pub(super) fn mark_cleanup(
    state: &dyn StatePorts,
    scope: &CandidateScope,
    row: &StoredRecord,
    phase: &str,
) -> Result<(), WeftonError> {
    state.project_store(&scope.project_id)?.update(
        TABLE,
        &scope.agent_id,
        Some(row.version),
        &mut |current| {
            current.fields.insert("cleanup".into(), text(phase));
            Ok(Some(current.clone()))
        },
    )?;
    Ok(())
}

fn closed_row(state: &dyn StatePorts, scope: &CandidateScope) -> Result<StoredRecord, WeftonError> {
    scope.candidate_ref()?;
    let row = state
        .project_store(&scope.project_id)?
        .get(TABLE, &scope.agent_id)?
        .ok_or_else(refused)?;
    // The closed writer receipt identifies the collected work. A report can
    // register that work at a later revision after a compare-and-set conflict.
    let collected_for = number(&row, "revision")?;
    if string(&row, "stage")? != "closed"
        || string(&row, "task")? != scope.task_id
        || collected_for == 0
        || collected_for > scope.report_revision
        || number(&row, "epoch")? == 0
    {
        return Err(refused());
    }
    string(&row, "tree")?;
    Ok(row)
}

pub(super) fn closed(
    state: &dyn StatePorts,
    scope: &CandidateScope,
) -> Result<ClosedReceipt, WeftonError> {
    let row = closed_row(state, scope)?;
    let allocation = current_allocation(state, scope, string(&row, "path")?)?;
    if allocation.root != string(&row, "root")?
        || allocation.integration != string(&row, "integration")?
    {
        return Err(refused());
    }
    let epoch = number(&row, "epoch")?;
    Ok(ClosedReceipt {
        allocation,
        row,
        epoch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn record(id: &str, fields: &[(&str, JsonValue)]) -> StoredRecord {
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(key, value)| ((*key).into(), value.clone()))
                .collect(),
        }
    }

    fn scope() -> CandidateScope {
        CandidateScope {
            project_id: "proj_00000000000000000000000000000001".into(),
            agent_id: "agent_00000000000000000000000000000002".into(),
            task_id: "task_00000000000000000000000000000003".into(),
            report_revision: 2,
        }
    }

    fn old_receipt() -> StoredRecord {
        record(
            "agent_00000000000000000000000000000002",
            &[
                ("task", text("task_00000000000000000000000000000003")),
                ("revision", num(1)),
                ("stage", text("closed")),
                ("base", text(&"b".repeat(40))),
                ("integration", text("integration-repository")),
                ("epoch", num(1)),
            ],
        )
    }

    fn task_row(state: &str, revision: u64) -> StoredRecord {
        let witness = JsonValue::Object(
            [
                (
                    "projectId".into(),
                    text("proj_00000000000000000000000000000001"),
                ),
                (
                    "agentId".into(),
                    text("agent_00000000000000000000000000000002"),
                ),
                (
                    "taskId".into(),
                    text("task_00000000000000000000000000000003"),
                ),
                ("reportRevision".into(), num(1)),
                ("tip".into(), text(&"a".repeat(40))),
                ("base".into(), text(&"b".repeat(40))),
                ("repoIdentity".into(), text("integration-repository")),
                ("ownerEpoch".into(), text("1")),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        );
        record(
            "task_00000000000000000000000000000003",
            &[
                ("state", text(state)),
                ("reportRevision", num(revision)),
                ("tip", text(&"a".repeat(40))),
                ("lastReworkReviewId", text("review-1")),
                ("winCandidate", witness),
            ],
        )
    }

    fn allowed(task: &StoredRecord, scope: &CandidateScope) -> bool {
        replacement_allowed(&old_receipt(), task, scope, |task, revision, tip| {
            Ok(string(task, "lastReworkReviewId")? == "review-1"
                && revision == 1
                && tip == "a".repeat(40))
        })
        .unwrap()
    }

    #[test]
    fn a_pending_run_is_abandoned_only_when_no_process_of_the_install_lives() {
        let probe = |answer: Result<Option<u32>, WeftonError>| {
            let holder: wefton_artifacts::native_lease::InstallHolder =
                Arc::new(move || answer.clone());
            abandoned(&holder)
        };
        assert_eq!(probe(Ok(None)), Ok(()));
        let live = probe(Ok(Some(4242))).unwrap_err();
        assert_eq!(
            live.details.get("reason"),
            Some(&text("win_writer_run_live"))
        );
        assert!(live.message.contains("4242"));
        let unknown = probe(Err(refused())).unwrap_err();
        assert_eq!(
            unknown.details.get("reason"),
            Some(&text("win_writer_run_unknown"))
        );
    }

    #[test]
    fn closed_receipt_replacement_follows_review_evidence() {
        let scope = scope();
        assert!(allowed(&task_row("IN_PROGRESS", 1), &scope));
        assert!(allowed(&task_row("DONE", 1), &scope));
        assert!(!allowed(&task_row("REPORTED", 2), &scope));
        assert!(!allowed(&task_row("REPORTED", 1), &scope));
        assert!(allowed(&task_row("ASSIGNED", 0), &scope));
        let mut other = scope.clone();
        other.task_id = "task_00000000000000000000000000000009".into();
        assert!(!allowed(&task_row("IN_PROGRESS", 1), &other));
        let mut forged = task_row("IN_PROGRESS", 1);
        forged
            .fields
            .insert("lastReworkReviewId".into(), text("other-review"));
        assert!(!allowed(&forged, &scope));
    }
}
