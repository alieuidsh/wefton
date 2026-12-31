use super::{binding, *};
use crate::review_assign::lifecycle::{string, unsigned};
use std::time::Instant;
use wefton_contracts::{
    platform_records::BackendSpawnRequest,
    platform_tree_records::{AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism},
};
use wefton_foundation::core_ids::validate_id;
use wefton_state_ports::{
    filesystem::FilesystemPort,
    store::{AdvisoryLock, StorePort, default_lock_options},
};

pub(super) const PHASE: &str = "windows_review_phase";
const OWNER: &str = "windows_review_owner";
const TREE: &str = "windows_review_closed_tree";

fn unconfirmed() -> WeftonError {
    fail(
        ErrorCode::Conflict,
        "Reviewer Job termination and grant cleanup are unconfirmed / 無法確認審查工作的終止與權限清理"
            .into(),
        vec![("reason".into(), s("windows_review_cleanup_unconfirmed"))],
    )
}

fn coordinates(copy: &ReviewCopy, data_root: &Path) -> Result<String, WeftonError> {
    let root = ordinary_path(&copy.root_dir);
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            name.strip_prefix(NATIVE_REVIEW_COPY_PREFIX)
                .is_some_and(|id| {
                    id.len() == 16 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
                })
        })
        .ok_or_else(unconfirmed)?;
    let [_, _, content, scratch] = copy.isolation.directories.as_slice() else {
        return Err(unconfirmed());
    };
    if root.parent() != Some(ordinary_path(data_root).join(REVIEW_COPY_DIRNAME).as_path())
        || ordinary_path(&copy.dir) != root.join("work/files")
        || ordinary_path(&copy.tmp_dir) != root.join("scratch/files")
        || content.path != copy.dir
        || scratch.path != copy.tmp_dir
        || copy.report_revision == 0
    {
        return Err(unconfirmed());
    }
    if !super::archive_copy::ref_component(&copy.reviewer_agent_id) {
        return Err(unconfirmed());
    }
    Ok(name.into())
}

fn lock(
    store: &dyn StorePort,
    name: &str,
    end: Instant,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    let mut options = default_lock_options();
    options.timeout = options.timeout.min(
        end.saturating_duration_since(
            clock
                .deadline_after(std::time::Duration::ZERO)
                .ok_or_else(unconfirmed)?,
        ),
    );
    if options.timeout.is_zero() {
        return Err(unconfirmed());
    }
    store.acquire_file_lock(
        Path::new(&format!("locks/windows-review-{name}.lock")),
        &options,
    )
}

fn get_binding(
    store: &dyn StorePort,
    project: &str,
    name: &str,
) -> Result<StoredRecord, WeftonError> {
    store
        .get(binding::COLLECTION, &binding::binding_id(project, name))?
        .ok_or_else(unconfirmed)
}

fn bound_directories(
    fs: &dyn FilesystemPort,
    copy: &ReviewCopy,
    row: &StoredRecord,
) -> Result<EntryIdentity, WeftonError> {
    let Some(JsonValue::Array(bound)) = row.fields.get("isolation_directories") else {
        return Err(unconfirmed());
    };
    let [_, _, _, _] = bound.as_slice() else {
        return Err(unconfirmed());
    };
    let mut envelope = None;
    for (directory, entry) in copy.isolation.directories.iter().zip(bound) {
        let JsonValue::Object(fields) = entry else {
            return Err(unconfirmed());
        };
        let live = entry_identity(fs, &directory.path)?;
        if live.kind != EntryKind::Directory
            || (live.device, live.inode) != (directory.identity.device, directory.identity.inode)
            || string(fields, "path") != directory.path.to_str()
            || fields.get("identity") != Some(&binding::identity_value(&live))
        {
            return Err(unconfirmed());
        }
        if directory.path == copy.root_dir {
            envelope = Some(live);
        }
    }
    envelope.ok_or_else(unconfirmed)
}

pub struct WindowsReviewRun {
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    request: BackendSpawnRequest,
    name: String,
    previous: StoredRecord,
    running: StoredRecord,
}

pub fn reserve_windows_review_launch(
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
    request: &BackendSpawnRequest,
    assignment: &str,
    end: Instant,
) -> Result<WindowsReviewRun, WeftonError> {
    let work = &request.work;
    let ([task_id], [content, scratch], [primary]) = (
        work.task_ids.as_slice(),
        request.policy.review_roots.as_slice(),
        request.policy.approved_root_identities.as_slice(),
    ) else {
        return Err(unconfirmed());
    };
    let project = &work.project_id;
    validate_id(project)?;
    validate_id(task_id)?;
    validate_id(&work.agent_id)?;
    let data_root = state.filesystem().bound_data_root()?;
    if request.scope.os != "windows"
        || request.scope.project_id.as_ref() != Some(project)
        || ordinary_path(Path::new(&request.scope.data_dir_identity)) != ordinary_path(&data_root)
        || request.policy.role != "reviewer"
        || work.scope != request.scope
        || work.owner_epoch == 0
        || request.request_id.is_empty()
        || work.run_id.is_empty()
        || work.attempt_id.is_empty()
    {
        return Err(unconfirmed());
    }
    let store = state.project_store(project)?;
    let task = crate::review_assign::lifecycle::task(store, project, task_id)?;
    let revision = unsigned(&task.fields, "reportRevision").ok_or_else(unconfirmed)?;
    let copy = parse_stored_copy(launch_copy_attachment(
        &task.fields,
        &work.agent_id,
        revision,
        assignment,
    )?)?;
    if string(&task.fields, "state") != Some("REPORTED")
        || revision != copy.report_revision
        || copy.reviewer_agent_id != work.agent_id
        || primary != content
        || ordinary_path(Path::new(content)) != ordinary_path(&copy.dir)
        || ordinary_path(Path::new(scratch)) != ordinary_path(&copy.tmp_dir)
    {
        return Err(unconfirmed());
    }
    let name = coordinates(&copy, &data_root)?;
    let _lock = lock(store, &name, end, clock.as_ref())?;
    if store.get("tasks", task_id)?.as_ref() != Some(&task) {
        return Err(unconfirmed());
    }
    binding::verify_launch_binding(state.as_ref(), project, task_id, &copy, Some(assignment))?;
    let binding = get_binding(store, project, &name)?;
    bound_directories(state.filesystem(), &copy, &binding)?;
    if string(&binding.fields, PHASE) == Some("running") {
        return Err(super::scratch::failure(
            &copy.tmp_dir,
            fail(
                ErrorCode::Conflict,
                "The earlier review Job has no verified closure".into(),
                vec![("reason".into(), s("review_scratch_busy"))],
            ),
        ));
    }
    if string(&binding.fields, "request_id") != Some(assignment)
        || !releasable(&binding.fields)
        || clock
            .deadline_after(std::time::Duration::ZERO)
            .ok_or_else(unconfirmed)?
            >= end
    {
        return Err(unconfirmed());
    }
    let copies =
        archive_copy::review_copies_with_git(state.clone(), project.clone(), clock.clone(), git);
    super::scratch::reset(&copies, &task, &copy, &binding, end)?;
    let owner = JsonValue::Object(
        [
            ("launch".into(), s(&request.request_id)),
            ("run".into(), s(&work.run_id)),
            ("attempt".into(), s(&work.attempt_id)),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(work.owner_epoch)),
            ),
        ]
        .into(),
    );
    let running = store
        .update(
            binding::COLLECTION,
            &binding.id,
            Some(binding.version),
            &mut |row| {
                super::restart::spend(row, work)?;
                row.fields.insert(PHASE.into(), s("running"));
                row.fields.insert(OWNER.into(), owner.clone());
                row.fields.remove(TREE);
                Ok(Some(row.clone()))
            },
        )?
        .value;
    Ok(WindowsReviewRun {
        state,
        clock,
        request: request.clone(),
        name,
        previous: binding,
        running,
    })
}

impl WindowsReviewRun {
    pub fn verified_aborted(&self, end: Instant) -> Result<(), WeftonError> {
        let project = &self.request.work.project_id;
        let store = self.state.project_store(project)?;
        let _lock = lock(store, &self.name, end, self.clock.as_ref())?;
        let row = get_binding(store, project, &self.name)?;
        if row != self.running
            || self
                .clock
                .deadline_after(std::time::Duration::ZERO)
                .ok_or_else(unconfirmed)?
                >= end
        {
            return Err(unconfirmed());
        }
        store.update(
            binding::COLLECTION,
            &row.id,
            Some(row.version),
            &mut |record| {
                record.fields.clone_from(&self.previous.fields);
                Ok(None)
            },
        )?;
        Ok(())
    }

    pub fn verified_closed(
        &self,
        tree: &ProcessTreeIdentity,
        end: Instant,
    ) -> Result<(), WeftonError> {
        let request = &self.request;
        if tree.scope != request.scope
            || tree.request_id != request.request_id
            || tree.owner_epoch != request.work.owner_epoch
            || tree.work_identity_ref != request.work.attempt_id
            || tree.assignment_status != AssignmentStatus::Verified
            || tree.supervision_mechanism != SupervisionMechanism::Job
            || tree.tree_id.is_empty()
            || tree.root_pid == 0
            || tree.root_start_identity.is_empty()
        {
            return Err(unconfirmed());
        }
        let project = &request.work.project_id;
        let store = self.state.project_store(project)?;
        let _lock = lock(store, &self.name, end, self.clock.as_ref())?;
        let row = get_binding(store, project, &self.name)?;
        if matches!(string(&row.fields, PHASE), Some("closed" | "removing"))
            && row.fields.get(OWNER) == self.running.fields.get(OWNER)
            && string(&row.fields, TREE) == Some(&tree.tree_id)
        {
            return Ok(());
        }
        if row != self.running
            || self
                .clock
                .deadline_after(std::time::Duration::ZERO)
                .ok_or_else(unconfirmed)?
                >= end
        {
            return Err(unconfirmed());
        }
        store.update(
            binding::COLLECTION,
            &row.id,
            Some(row.version),
            &mut |record| {
                record.fields.insert(PHASE.into(), s("closed"));
                record.fields.insert(TREE.into(), s(&tree.tree_id));
                Ok(None)
            },
        )?;
        Ok(())
    }
}

fn releasable(fields: &BTreeMap<String, JsonValue>) -> bool {
    match string(fields, PHASE) {
        Some("unstarted") => !fields.contains_key(OWNER) && !fields.contains_key(TREE),
        Some("closed") => {
            matches!(fields.get(OWNER), Some(JsonValue::Object(owner))
                if unsigned(owner, "epoch").is_some_and(|epoch| epoch != 0)
                    && ["launch", "run", "attempt"].iter().all(|key|
                        string(owner, key).is_some_and(|value| !value.is_empty())))
                && string(fields, TREE).is_some_and(|tree| !tree.is_empty())
        }
        _ => false,
    }
}

pub(super) fn closed_for_repair(binding: &StoredRecord) -> bool {
    string(&binding.fields, PHASE) == Some("closed") && releasable(&binding.fields)
}

pub(super) struct ReviewRemoval {
    _guard: Box<dyn AdvisoryLock>,
    envelope: Option<EntryIdentity>,
}

impl ReviewRemoval {
    pub(super) fn remove(
        &self,
        fs: &dyn FilesystemPort,
        root: &Path,
        _owned: &super::OwnedEnvelope,
    ) -> Result<(), WeftonError> {
        let expected = self.envelope.as_ref().ok_or_else(unconfirmed)?;
        let parent = root.parent().ok_or_else(unconfirmed)?;
        let name = root.file_name().ok_or_else(unconfirmed)?;
        archive_copy::clear_bound_read_only(fs, root, Some(expected))?;
        let boundary = acquire_directory(fs, parent)?;
        let removed = boundary.remove_tree_expect(Path::new(name), expected);
        let closed = boundary.close();
        if !removed? {
            return Err(unconfirmed());
        }
        closed
    }
}

pub(super) fn authorize_removal(
    copies: &ReviewCopies,
    copy: &ReviewCopy,
    expected_task: Option<&str>,
    already_removed: bool,
) -> Result<ReviewRemoval, WeftonError> {
    let project = &copies._project_id;
    let state = copies._state.as_ref();
    let fs = state.filesystem();
    let data_root = fs.bound_data_root()?;
    let name = coordinates(copy, &data_root)?;
    let store = binding::owner_store(copies)?;
    let guard = lock(
        store,
        &name,
        copies
            ._clock
            .deadline_after(default_lock_options().timeout)
            .ok_or_else(unconfirmed)?,
        copies._clock.as_ref(),
    )?;
    let row = get_binding(store, project, &name)?;
    let fields = &row.fields;
    let task = string(fields, "task_id").ok_or_else(unconfirmed)?;
    if expected_task.is_some_and(|id| id != task)
        || unsigned(fields, "report_revision") != Some(copy.report_revision)
        || fields.get("data_root_identity")
            != Some(&binding::identity_value(&entry_identity(fs, &data_root)?))
        || [
            ("state", Some("active")),
            ("project_id", Some(project.as_str())),
            ("copy_id", Some(name.as_str())),
            ("reviewer_agent_id", Some(copy.reviewer_agent_id.as_str())),
            ("root_dir", copy.root_dir.to_str()),
            ("copy_dir", copy.dir.to_str()),
            ("tmp_dir", copy.tmp_dir.to_str()),
        ]
        .into_iter()
        .any(|(key, value)| value.is_none() || string(fields, key) != value)
    {
        return Err(unconfirmed());
    }
    let fenced = string(fields, PHASE) == Some("removing");
    if already_removed {
        if !fenced || !matches!(inspect_entry(fs, &copy.root_dir), Ok((None, false))) {
            return Err(unconfirmed());
        }
        return Ok(ReviewRemoval {
            _guard: guard,
            envelope: None,
        });
    }
    if !fenced && !releasable(fields) {
        return Err(unconfirmed());
    }
    // Cleanup must still work when the policy changed since assignment.
    binding::verify_copy_binding(state, project, task, copy, None)?;
    let envelope = bound_directories(fs, copy, &row)?;
    if !fenced {
        store.update(
            binding::COLLECTION,
            &row.id,
            Some(row.version),
            &mut |record| {
                record.fields.insert(PHASE.into(), s("removing"));
                Ok(None)
            },
        )?;
    }
    Ok(ReviewRemoval {
        _guard: guard,
        envelope: Some(envelope),
    })
}
