use crate::{
    app_entry::win_candidate::{
        CandidateRequest, ClosedWriterClone, CollectorPaths, NativeCandidateCleanup,
        NativeCandidateScope, NativeGitClosure, ObjectInventory, WinCandidateCollector,
        WriterCleanupScope,
    },
    windows_candidate_repo,
    windows_writer::{self, ClosedReceipt, refused},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use wefton_foundation::{
    core_error::{JsonValue, WeftonError},
    core_ids::{new_id, opaque_id_text},
};
use wefton_messages::task_lifecycle::{
    CandidateCollectionError, CandidateLease, CandidateScope, CandidateWitness, NativeReportGit,
    full_claim,
};
use wefton_review::review_copy::archive_copy::WindowsReviewCandidate;
use wefton_state_ports::{
    filesystem::{
        AcquisitionRequest, EntryIdentity, FilesystemBoundary, FilesystemPort, ListedEntry,
    },
    store::{AdvisoryLock, StatePorts, StoredRecord},
};

pub(super) struct Collector;

struct Sealed {
    witness: CandidateWitness,
    receipt: StoredRecord,
    end: Instant,
    _lock: Box<dyn AdvisoryLock>,
}

impl CandidateLease for Sealed {
    fn witness(&self) -> &CandidateWitness {
        &self.witness
    }

    fn revalidate(&self, state: &dyn StatePorts) -> Result<(), WeftonError> {
        let current = windows_writer::closed(state, &self.witness.scope)?;
        if current.row != self.receipt {
            return Err(refused());
        }
        verify(state, &self.witness, Some(self.end))
    }

    fn move_to_revision(
        &mut self,
        state: &dyn StatePorts,
        revision: u64,
    ) -> Result<(), WeftonError> {
        let mut new_scope = self.witness.scope.clone();
        if revision <= new_scope.report_revision {
            return Err(refused());
        }
        new_scope.report_revision = revision;
        let destination = new_scope.candidate_ref()?;
        let store = state.project_store(&new_scope.project_id)?;
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            store,
            &new_scope.project_id,
        )?;
        let task = store
            .get("tasks", &new_scope.task_id)?
            .ok_or_else(refused)?;
        if windows_writer::number(&task, "reportRevision")?.checked_add(1) != Some(revision)
            || windows_writer::string(&task, "assignee")? != new_scope.agent_id
            || uses_candidate_ref(&task, &self.witness.reference)
            || windows_writer::closed(state, &self.witness.scope)?.row != self.receipt
        {
            return Err(refused());
        }
        windows_candidate_repo::move_ref(
            state,
            &review_candidate(
                &self.witness,
                &JsonValue::String(self.witness.repo_identity.clone()),
                &JsonValue::String(self.witness.owner_epoch.clone()),
            ),
            &destination,
            self.end,
        )?;
        self.witness.scope = new_scope;
        self.witness.reference = destination;
        Ok(())
    }

    fn registered(self: Box<Self>) {}
}

fn uses_candidate_ref(task: &StoredRecord, reference: &str) -> bool {
    matches!(
        task.fields.get("winCandidate"),
        Some(JsonValue::Object(fields))
            if matches!(fields.get("ref"), Some(JsonValue::String(value)) if value == reference)
    )
}

fn review_candidate<'a>(
    witness: &'a CandidateWitness,
    identity: &'a JsonValue,
    epoch: &'a JsonValue,
) -> WindowsReviewCandidate<'a> {
    WindowsReviewCandidate {
        project: &witness.scope.project_id,
        agent: &witness.scope.agent_id,
        task: &witness.scope.task_id,
        revision: witness.scope.report_revision,
        base: &witness.base,
        tip: &witness.tip,
        prior_tip: None,
        reference: &witness.reference,
        repo_identity: identity,
        owner_epoch: epoch,
    }
}

fn verify(
    state: &dyn StatePorts,
    witness: &CandidateWitness,
    end: Option<Instant>,
) -> Result<(), WeftonError> {
    if witness.scope.candidate_ref()? != witness.reference {
        return Err(refused());
    }
    let identity = JsonValue::String(witness.repo_identity.clone());
    let epoch = JsonValue::String(witness.owner_epoch.clone());
    let candidate = review_candidate(witness, &identity, &epoch);
    let repo = match end {
        Some(end) => windows_candidate_repo::open_until(state, &candidate, end)?,
        None => windows_candidate_repo::open(state, &candidate)?,
    };
    if repo.resolve_ref()? != witness.tip {
        return Err(refused());
    }
    Ok(())
}

struct Inventory;
impl ObjectInventory for Inventory {
    fn list(
        &self,
        worker: &dyn FilesystemBoundary,
        directory: &Path,
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<ListedEntry>, WeftonError> {
        if Instant::now() >= deadline {
            return Err(refused());
        }
        let entries = worker.list_entries_bounded(directory, limit, 256 * limit)?;
        if Instant::now() >= deadline || entries.len() > limit {
            return Err(refused());
        }
        Ok(entries)
    }
}

fn pinned_boundary(
    fs: &dyn FilesystemPort,
    path: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pin = fs.checked_path(path, false)?;
    pin.check()?;
    pin.check_parents()?;
    fs.acquire(&AcquisitionRequest {
        registered_source: path.into(),
        authorized_identity: pin.identity().ok_or_else(refused)?,
    })
}

struct AttemptDirs {
    parent: Box<dyn FilesystemBoundary>,
    dirs: Vec<(String, EntryIdentity)>,
    handed_off: bool,
}

impl AttemptDirs {
    fn add(&mut self, name: &str, path: &Path, private: bool) -> Result<PathBuf, WeftonError> {
        self.parent.validate_for_launch()?;
        let leaf = Path::new(name);
        let identity = if private {
            wefton_isolation_backends::win_mxc_os::create_host_only_directory(path, name)?;
            self.parent.stat(leaf)?.ok_or_else(refused)?
        } else {
            self.parent.create_directory(leaf)?.identity()
        };
        self.dirs.push((name.into(), identity));
        Ok(path.join(leaf))
    }
}

impl Drop for AttemptDirs {
    fn drop(&mut self) {
        if !self.handed_off && self.parent.validate_for_launch().is_ok() {
            for (leaf, id) in self.dirs.iter().rev() {
                let _ = self.parent.remove_tree_expect(Path::new(leaf), id);
            }
        }
    }
}

fn with_writer<R>(
    state: &dyn StatePorts,
    receipt: &ClosedReceipt,
    request: &CandidateRequest<'_>,
    use_writer: impl FnOnce(
        &ClosedWriterClone<'_>,
        &dyn FilesystemBoundary,
        &Path,
    ) -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    let fs = state.filesystem();
    let root = Path::new(&receipt.allocation.path);
    let parent_path = root.parent().ok_or_else(refused)?;
    let leaf = root
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(refused)?;
    let worker = pinned_boundary(fs, root)?;
    let parent = pinned_boundary(fs, parent_path)?;
    let clone = parent.acquire_owned(
        Path::new(leaf),
        &worker.identity(),
        "windows-writer-allocation",
    )?;
    let integration_path = Path::new(&receipt.allocation.repository).join(".git");
    let integration = fs.checked_path(&integration_path, false)?;
    let scope = WriterCleanupScope {
        parent: parent.as_ref(),
        parent_path,
        leaf,
        clone: clone.as_ref(),
        integration_path: &integration_path,
        integration: integration.as_ref(),
    };
    let closed = ClosedWriterClone::from_closed_receipt(&scope, request, receipt)?;
    use_writer(&closed, worker.as_ref(), &integration_path)
}

fn nominate<'a>(
    scope: &'a CandidateScope,
    receipt: &'a ClosedReceipt,
    tip: &'a str,
) -> CandidateRequest<'a> {
    CandidateRequest {
        project_id: &scope.project_id,
        agent_id: &scope.agent_id,
        task_id: &scope.task_id,
        report_revision: scope.report_revision,
        assigned_branch: &receipt.allocation.branch,
        expected_base: &receipt.allocation.base,
        nominated_tip: tip,
    }
}

fn collect(
    state: &dyn StatePorts,
    scope: &CandidateScope,
    receipt: &ClosedReceipt,
    tip: &str,
    end: Instant,
    dirty_status: &mut Option<Vec<u8>>,
) -> Result<CandidateWitness, WeftonError> {
    let request = nominate(scope, receipt, tip);
    request.candidate_ref()?;
    let data_root = state.filesystem().bound_data_root()?;
    let fs = state.filesystem();
    let git = windows_candidate_repo::installation(fs, end)?;
    let (images, search) = git.closure()?;
    let program = images.first().ok_or_else(refused)?.path;
    let tag = new_id("candidate")?;
    let tag = opaque_id_text(&tag);
    let scratch_leaf = format!("scratch-{tag}");
    let quarantine_leaf = format!("quarantine-{tag}");
    let mut attempt = AttemptDirs {
        parent: pinned_boundary(fs, git.root())?,
        dirs: Vec::new(),
        handed_off: false,
    };
    let scratch = attempt.add(&scratch_leaf, git.root(), false)?;
    let quarantine_root = attempt.add(&quarantine_leaf, git.root(), true)?;
    let scratch_boundary = pinned_boundary(fs, &scratch)?;
    for leaf in ["git", "hooks", "tmp"] {
        scratch_boundary.create_directory(Path::new(leaf))?;
    }
    scratch_boundary.create_file(Path::new("empty"), b"", 0o600)?;
    let admin = pinned_boundary(fs, &scratch.join("git"))?;
    let quarantine: Arc<dyn FilesystemBoundary> = Arc::from(pinned_boundary(fs, &quarantine_root)?);
    for leaf in ["import", "hooks", "tmp"] {
        quarantine.create_directory(Path::new(leaf))?;
    }
    quarantine.create_file(Path::new("empty"), b"", 0o600)?;
    let import_repo = quarantine_root.join("import");
    let import_pin = fs.checked_path(&import_repo, false)?;
    let system =
        PathBuf::from(wefton_process::win_process::windows_system_root().ok_or_else(refused)?);
    with_writer(
        state,
        receipt,
        &request,
        |closed, worker, integration_git_dir| {
            let result = WinCandidateCollector::collect_until(
                &request,
                NativeCandidateScope {
                    closed,
                    worker,
                    runtime: &NativeGitClosure {
                        images: &images,
                        search: &search,
                    },
                    collector: CollectorPaths {
                        git: program,
                        git_dir: &scratch.join("git"),
                        work_tree: Path::new(&receipt.allocation.path),
                        empty_hooks: &scratch.join("hooks"),
                        empty_config: &scratch.join("empty"),
                        scratch: &scratch,
                        temp: &scratch.join("tmp"),
                        system_root: &system,
                        com_spec: &system.join("System32/cmd.exe"),
                        closure_path: &search,
                    },
                    admin: admin.as_ref(),
                    data_root: &data_root,
                    integration_git_dir,
                    quarantine: quarantine.clone(),
                    quarantine_root: &quarantine_root,
                    import_repo: &import_repo,
                    import_pin: import_pin.as_ref(),
                    cleanup: NativeCandidateCleanup {
                        parent: attempt.parent.as_ref(),
                        scratch_leaf: &scratch_leaf,
                        quarantine_leaf: &quarantine_leaf,
                    },
                    host_empty_hooks: &quarantine_root.join("hooks"),
                    host_empty_config: &quarantine_root.join("empty"),
                    host_temp: &quarantine_root.join("tmp"),
                    inventory: &Inventory,
                    project_store: state.project_store(&scope.project_id)?,
                },
                end,
                &mut attempt.handed_off,
                dirty_status,
            );
            let evidence = result?;
            Ok(CandidateWitness {
                scope: scope.clone(),
                tip: evidence.tip().into(),
                base: evidence.base().into(),
                reference: evidence.reference().into(),
                repo_identity: windows_candidate_repo::repo_identity(
                    &evidence.binding().integration_repo,
                )?,
                owner_epoch: evidence.binding().issue_epoch.to_string(),
            })
        },
    )
}

impl NativeReportGit for Collector {
    fn collect(
        &self,
        state: &dyn StatePorts,
        worker: &StoredRecord,
        scope: &CandidateScope,
        claimed_tip: &str,
    ) -> Result<Box<dyn CandidateLease>, CandidateCollectionError> {
        let mut dirty_status = None;
        let end = Instant::now() + Duration::from_secs(60);
        let lock =
            windows_writer::lock(state, scope, end).map_err(CandidateCollectionError::Machine)?;
        let receipt =
            windows_writer::closed(state, scope).map_err(CandidateCollectionError::Machine)?;
        let task = state
            .project_store(&scope.project_id)
            .and_then(|store| store.get("tasks", &scope.task_id))
            .and_then(|row| row.ok_or_else(refused))
            .map_err(CandidateCollectionError::Machine)?;
        let receipt_revision = windows_writer::number(&receipt.row, "revision")
            .map_err(CandidateCollectionError::Machine)?;
        if receipt_revision
            <= windows_writer::number(&task, "reportRevision")
                .map_err(CandidateCollectionError::Machine)?
            && matches!(task.fields.get("winCandidate"), Some(JsonValue::Object(fields))
                if fields.get("ownerEpoch") == Some(&JsonValue::String(receipt.epoch.to_string())))
        {
            return Err(CandidateCollectionError::Refused(refused()));
        }
        let worktree = windows_writer::string(worker, "worktree")
            .map_err(CandidateCollectionError::Machine)?;
        if worker.id != scope.agent_id || worktree != receipt.allocation.path {
            return Err(CandidateCollectionError::Refused(refused()));
        }
        // A short `tip=` is completed from the worker's branch ref; the
        // collection below checks the full commit against HEAD.
        let branch_bytes = if claimed_tip.len() == 40 {
            None
        } else {
            let branch = Path::new(".git/refs/heads").join(&receipt.allocation.branch);
            let boundary = pinned_boundary(state.filesystem(), Path::new(&receipt.allocation.path))
                .map_err(CandidateCollectionError::Machine)?;
            Some(
                boundary
                    .read_bounded(&branch, 43)
                    .map_err(CandidateCollectionError::Machine)?,
            )
        };
        let tip =
            full_claim(claimed_tip, || branch_bytes).map_err(CandidateCollectionError::Refused)?;
        let witness = collect(state, scope, &receipt, &tip, end, &mut dirty_status).map_err(
            |error: WeftonError| {
                let reason = match error.details.get("reason") {
                    Some(JsonValue::String(reason)) => reason.as_str(),
                    _ => "",
                };
                if reason == "win_candidate_dirty_worktree"
                    && let Some(status) = dirty_status
                {
                    return CandidateCollectionError::DirtyPorcelain(status);
                }
                if matches!(
                    reason,
                    "win_candidate_branch_mismatch"
                        | "win_candidate_tip_mismatch"
                        | "win_candidate_parent_mismatch"
                        | "win_candidate_request_invalid"
                ) {
                    return CandidateCollectionError::Refused(error);
                }
                CandidateCollectionError::Machine(error)
            },
        )?;
        Ok(Box::new(Sealed {
            witness,
            receipt: receipt.row,
            end,
            _lock: lock,
        }) as Box<dyn CandidateLease>)
    }

    fn verify_registered(
        &self,
        state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError> {
        windows_writer::verify_witness(state, witness)?;
        verify(state, witness, None)
    }

    fn cleanup_closed(
        &self,
        state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError> {
        let end = Instant::now() + Duration::from_secs(15);
        let _lock = windows_writer::lock(state, &witness.scope, end)?;
        let row = windows_writer::verify_witness(state, witness)?;
        verify(state, witness, Some(end))?;
        let phase = row.fields.get("cleanup").and_then(|value| match value {
            JsonValue::String(value) => Some(value.as_str()),
            _ => None,
        });
        let path = Path::new(windows_writer::string(&row, "path")?);
        let parent = pinned_boundary(state.filesystem(), path.parent().ok_or_else(refused)?)?;
        let leaf = Path::new(path.file_name().ok_or_else(refused)?);
        if windows_candidate_repo::repo_identity(&parent.identity())?
            != windows_writer::string(&row, "parent")?
        {
            return Err(refused());
        }
        if matches!(phase, Some("removing" | "removed")) && parent.stat(leaf)?.is_none() {
            if phase == Some("removing") {
                windows_writer::mark_cleanup(state, &witness.scope, &row, "removed")?;
            }
            return Ok(());
        }
        if phase == Some("removed") || Instant::now() >= end {
            return Err(refused());
        }
        let receipt = windows_writer::closed(state, &witness.scope)?;
        if phase.is_none() {
            windows_writer::mark_cleanup(state, &witness.scope, &row, "removing")?;
        }
        with_writer(
            state,
            &receipt,
            &nominate(&witness.scope, &receipt, &witness.tip),
            |closed, _, _| {
                if Instant::now() >= end {
                    return Err(refused());
                }
                closed.cleanup()
            },
        )?;
        let current = windows_writer::verify_witness(state, witness)?;
        windows_writer::mark_cleanup(state, &witness.scope, &current, "removed")
    }
}

#[cfg(all(test, feature = "test-runtime"))]
#[path = "windows_report_git_tests.rs"]
mod tests;

#[cfg(all(test, feature = "test-runtime"))]
pub(crate) use tests::native_fixture_list_key;
