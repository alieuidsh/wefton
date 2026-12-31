use std::sync::Arc;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, VersionedPatch};

pub struct ProjectState {
    inner: Arc<dyn StatePorts>,
    project: String,
}

pub fn project_state(inner: Arc<dyn StatePorts>, project: String) -> Arc<dyn StatePorts> {
    Arc::new(ProjectState { inner, project })
}

pub struct CloseRequest {
    pub project: String,
    pub task_id: String,
    pub actor: String,
    pub reason: Option<String>,
    pub force: bool,
    pub answer_seat: Option<String>,
    pub waive_reason: Option<String>,
}

pub fn review_lock_path(project: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("locks/review-{project}.lock"))
}

pub fn close_sequence(
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    scoped: &Arc<dyn StatePorts>,
    root: &Arc<dyn StatePorts>,
    request: &CloseRequest,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    let (project, id, actor) = (
        request.project.as_str(),
        request.task_id.as_str(),
        request.actor.as_str(),
    );
    wefton_messages::task_lifecycle::authorize_close(tasks, id, actor)?;
    let _review = scoped.store().acquire_file_lock(
        &review_lock_path(project),
        &wefton_state_ports::store::default_lock_options(),
    )?;
    close_after_authorize(tasks, scoped, root, request, None)
}

/// Close under the caller's review lock and commit prepared ledger-anchor
/// changes in the same audited transaction as the close. The anchor is
/// prepared again while a rival chain move takes its number (see
/// `close_with_reprepared_anchor`).
pub fn close_sequence_with_anchor(
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    scoped: &Arc<dyn StatePorts>,
    root: &Arc<dyn StatePorts>,
    request: &CloseRequest,
    prepare: &mut dyn FnMut() -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError>,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    let (project, id, actor) = (
        request.project.as_str(),
        request.task_id.as_str(),
        request.actor.as_str(),
    );
    wefton_messages::task_lifecycle::authorize_close(tasks, id, actor)?;
    let _review = scoped.store().acquire_file_lock(
        &review_lock_path(project),
        &wefton_state_ports::store::default_lock_options(),
    )?;
    close_with_reprepared_anchor(scoped.store(), prepare, |changes| {
        close_after_authorize(tasks, scoped, root, request, Some(changes))
    })
}

pub fn close_sequence_under_review_lock(
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    scoped: &Arc<dyn StatePorts>,
    root: &Arc<dyn StatePorts>,
    request: &CloseRequest,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    wefton_messages::task_lifecycle::authorize_close(tasks, &request.task_id, &request.actor)?;
    close_after_authorize(tasks, scoped, root, request, None)
}

/// Review-lock close that commits prepared ledger-anchor changes in the
/// same audited transaction as the close. The anchor is prepared again
/// while a rival chain move takes its number (see
/// `close_with_reprepared_anchor`).
pub fn close_sequence_under_review_lock_with_anchor(
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    scoped: &Arc<dyn StatePorts>,
    root: &Arc<dyn StatePorts>,
    request: &CloseRequest,
    prepare: &mut dyn FnMut() -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError>,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    wefton_messages::task_lifecycle::authorize_close(tasks, &request.task_id, &request.actor)?;
    close_with_reprepared_anchor(scoped.store(), prepare, |changes| {
        close_after_authorize(tasks, scoped, root, request, Some(changes))
    })
}

/// Prepare the completion anchor and close with it in one audited
/// transaction; while a rival chain move takes the prepared number, pause
/// and prepare again on the advanced head, bounded like every direct chain
/// write. A failed commit writes neither the close nor the anchor, and the
/// close re-reads its task every round, so running again is safe; anything
/// but a moved chain (a refused close, a broken chain, a moved task row)
/// returns at once. When the tries run out the person reads one true
/// sentence, never the store's row text.
fn close_with_reprepared_anchor<T>(
    timer: &dyn wefton_state_ports::store::StorePort,
    prepare: &mut dyn FnMut() -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError>,
    mut close_once: impl FnMut(&[wefton_state_ports::store::AuditedChange]) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    use wefton_state_ports::store::ledger_chain::{
        CHAIN_WRITE_TRIES, chain_contended, chain_exhausted, chain_retry_pause,
    };
    for attempt in 0..CHAIN_WRITE_TRIES {
        if attempt > 0 {
            chain_retry_pause(timer, attempt as u32 - 1);
        }
        let changes = prepare()?;
        match close_once(&changes) {
            Ok(closed) => return Ok(closed),
            Err(error) if chain_contended(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Err(chain_exhausted())
}

/// Whether a forced close of this row cancels it: the same arms the
/// lifecycle close commits (see `close_attempt`: the split review
/// awaiting export, ASSIGNED/IN_PROGRESS, and the unstarted
/// READY/PENDING task). Only then does the close withdraw and end the
/// task's turns; a forced close that completes a report as done ends
/// nothing.
fn force_will_cancel(task: &wefton_state_ports::store::StoredRecord) -> bool {
    let state = match task.fields.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return false,
    };
    if matches!(state, "ASSIGNED" | "IN_PROGRESS") {
        return true;
    }
    if matches!(state, "READY" | "PENDING") {
        // The decoded revision defaults to zero when the field is
        // missing, like the lifecycle close reads it.
        use wefton_foundation::core_error::JsonNumber;
        return matches!(
            task.fields.get("reportRevision"),
            None | Some(JsonValue::Null)
                | Some(JsonValue::Number(JsonNumber::Unsigned(0)))
                | Some(JsonValue::Number(JsonNumber::Signed(0)))
        );
    }
    if state != "REPORTED" {
        return false;
    }
    // The split review awaiting export, mirrored field for field.
    if task.fields.get("reviewPartsRevision") != task.fields.get("reportRevision") {
        return false;
    }
    matches!(task.fields.get("reviewExportReask"), Some(JsonValue::Object(waiting)) if !waiting.is_empty())
        || matches!(task.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(parts)) if parts.values().any(|part| matches!(part, JsonValue::Object(fields) if !fields.contains_key("repairEvidence"))))
}

/// Whether the row reads as a committed forced cancel: CANCELLED with
/// the mark a racing start ends itself on.
fn force_cancelled_row(
    store: &dyn wefton_state_ports::store::StorePort,
    id: &str,
) -> Result<bool, WeftonError> {
    Ok(store.get("tasks", id)?.is_some_and(|task| {
        matches!(task.fields.get("state"), Some(JsonValue::String(state)) if state == "CANCELLED")
            && task.fields.contains_key("forceCancelledAt")
    }))
}

/// A waiver can leave a report awaiting promotion. Both outcomes stop its reviewer.
fn waived_row(
    store: &dyn wefton_state_ports::store::StorePort,
    id: &str,
) -> Result<bool, WeftonError> {
    Ok(store.get("tasks", id)?.is_some_and(|task| {
        matches!(task.fields.get("state"), Some(JsonValue::String(state)) if matches!(state.as_str(),"REPORTED" | "DONE"))
            && wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_some()
    }))
}

/// Whether the task still has live work: a live message, a running
/// turn, or a starting turn. Bounded scans; a scan that overflows
/// counts as live, so the finish runs instead of being skipped.
fn task_has_live_work(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let live = ["QUEUED", "ROUTED", "INJECTED"];
    match store.list_bounded(
        "messages",
        &|row| {
            matches!(row.fields.get("task_id"), Some(JsonValue::String(id)) if id == task_id)
                && matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if live.iter().any(|one| one == state))
        },
        1,
        4_096_000,
    )? {
        Bounded::Complete(rows) if rows.is_empty() => {}
        _ => return Ok(true),
    }
    for collection in ["runner-running", "runner-starting"] {
        let rows = match store.list_bounded(
            collection,
            &|row| {
                matches!(row.fields.get("project_id"), Some(JsonValue::String(found)) if found == project)
            },
            1_024,
            4_096_000,
        )? {
            Bounded::Complete(rows) => rows,
            Bounded::Exceeded { .. } => return Ok(true),
        };
        for row in rows {
            let Some(JsonValue::String(message_id)) = row.fields.get("message_id") else {
                continue;
            };
            if message_id.is_empty() {
                continue;
            }
            let ours = store
                .get("messages", message_id)?
                .and_then(|message| match message.fields.get("task_id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                })
                .as_deref()
                == Some(task_id);
            if ours {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// A forced waive close whose finish is still missing: DONE with a
/// matching waiver, and live work left (a crash behind the commit).
fn done_waived_needs_finish(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    id: &str,
) -> Result<bool, WeftonError> {
    if !store.get("tasks", id)?.is_some_and(|task| {
        matches!(task.fields.get("state"), Some(JsonValue::String(state)) if state == "DONE")
            && wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_some()
    }) {
        return Ok(false);
    }
    task_has_live_work(store, project, id)
}

fn stashed_copy_dir(copy: &JsonValue) -> Option<&str> {
    match copy {
        JsonValue::Object(fields) => match fields.get("dir") {
            Some(JsonValue::String(dir)) if !dir.is_empty() => Some(dir),
            _ => None,
        },
        _ => None,
    }
}

/// After a forced cancel commits (or when the same command runs again):
/// withdraw and end the task's turns through the same call as the
/// drop, then expire the stashed copy — unless a turn is not confirmed
/// ended, in which case the copy stays and the regular sweep takes it
/// later.
fn finish_force_cancel(
    root: &Arc<dyn StatePorts>,
    project: &str,
    id: &str,
    stashed_copy: Option<&JsonValue>,
) -> Result<(), WeftonError> {
    finish_force_close(root, project, id, stashed_copy, "task_force_cancelled")
}

/// After a forced waive close commits (or when the same command runs
/// again): the reviewer's turn ends first through the same call as a
/// force cancel, its end is confirmed, and only then the stashed copy
/// goes — unconfirmed, the copy stays and the regular sweep takes it
/// later.
fn finish_force_done(
    root: &Arc<dyn StatePorts>,
    project: &str,
    id: &str,
    stashed_copy: Option<&JsonValue>,
) -> Result<(), WeftonError> {
    finish_force_close(root, project, id, stashed_copy, "task_force_closed")
}

fn finish_force_close(
    root: &Arc<dyn StatePorts>,
    project: &str,
    id: &str,
    stashed_copy: Option<&JsonValue>,
    reason: &str,
) -> Result<(), WeftonError> {
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    crate::test_seams::pause_between_close_commit_and_scan();
    let stopped = crate::task_drop_stop::withdraw_and_end_turns(root, project, id, reason)?;
    for turn in &stopped {
        wefton_foundation::eprintln_clean!("{}", crate::task_drop_stop::format_stopped_turn(turn));
    }
    let Some(copy) = stashed_copy else {
        return Ok(());
    };
    if stopped.iter().all(|turn| turn.ended) {
        let copies = wefton_review::review_copy::review_copies(
            root.clone(),
            project.to_owned(),
            Arc::new(wefton_process::clock::NativeClock),
        );
        wefton_review::review_copy::expire_detached_review_copy(
            &copies,
            id,
            copy,
            wefton_review::review_copy::CopyRemovalReason::Cancel,
        )?;
        return Ok(());
    }
    match stashed_copy_dir(copy) {
        Some(dir) => wefton_foundation::eprintln_clean!(
            "kept review copy with half work in {dir} (reviewer not confirmed ended; the regular sweep takes it later) / 審查複本有未完成的工作，保留在 {dir}（審查者未確認已結束；定期清理稍後會處理它）"
        ),
        None => wefton_foundation::eprintln_clean!(
            "kept review copy with half work (reviewer not confirmed ended; the regular sweep takes it later) / 審查複本有未完成的工作，已保留（審查者未確認已結束；定期清理稍後會處理它）"
        ),
    }
    Ok(())
}

/// Called under the task transaction with the row that will be replaced.
pub(crate) fn check_landing(
    root: &dyn wefton_state_ports::store::StorePort,
    store: &dyn wefton_state_ports::store::StorePort,
    task: &wefton_state_ports::store::StoredRecord,
    project: &str,
    tip: &str,
    actor: &str,
) -> Result<wefton_messages::task_lifecycle::Landing, WeftonError> {
    use wefton_messages::task_lifecycle::Landing;
    let id = task.id.as_str();
    let Some((repo, resolved, whose)) = crate::project_main::resolve_for_project(root, project)?
    else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: format!(
                "Cannot check {tip} against main. Reopen project {project} with its repository before closing {id} / 請重新開啟專案後再結案"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("task_close_repo_unavailable".into()),
            )]
            .into(),
        });
    };
    if crate::project_main::task_on_current_main(&repo, &resolved, task, store, &whose)? {
        return Ok(Landing::Landed);
    }
    if let Some(landed) = crate::project_main::matching_changes(&repo, tip, &resolved.oid, &whose)?
    {
        return Ok(if landed {
            Landing::Landed
        } else {
            Landing::Nothing
        });
    }
    let data_dir = root
        .data_root()
        .unwrap_or_else(|| std::path::Path::new("."));
    let promote = wefton_foundation::next_command::command(&crate::next_commands::promote_words(
        id,
        project,
        actor,
        &resolved.oid,
        data_dir,
        "flag",
    ));
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("task_close_unmerged".into()),
    );
    details.insert("taskId".into(), JsonValue::String(id.to_string()));
    details.insert("tip".into(), JsonValue::String(tip.to_string()));
    details.insert("next".into(), JsonValue::String(promote.clone()));
    Ok(Landing::Pending(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: format!(
            "task {id} has not reached main: its work stays at {tip} until it is promoted; run: {promote} / 任務 {id} 尚未合併至 main：請執行：{promote}"
        ),
        details,
    }))
}

fn close_after_authorize(
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    scoped: &Arc<dyn StatePorts>,
    root: &Arc<dyn StatePorts>,
    request: &CloseRequest,
    anchor_changes: Option<&[wefton_state_ports::store::AuditedChange]>,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    let (project, id, actor, force) = (
        request.project.as_str(),
        request.task_id.as_str(),
        request.actor.as_str(),
        request.force,
    );
    // A retry after a crash behind the commit: the row already reads
    // CANCELLED with the force mark, so the same command goes straight
    // to the finishing — before any question about reports.
    if force && force_cancelled_row(scoped.store(), id)? {
        finish_force_cancel(root, project, id, None)?;
        return wefton_messages::task_lifecycle::get_task(tasks, id);
    }
    // A retry after a crash behind a forced waive close: the row
    // already reads DONE with the waiver, so the same command goes
    // straight to the finishing — but only while live work is left; a
    // finished waive answers the usual refusal below.
    if force && done_waived_needs_finish(scoped.store(), project, id)? {
        finish_force_done(root, project, id, None)?;
        return wefton_messages::task_lifecycle::get_task(tasks, id);
    }
    // A forced close stashes its review copy before the commit and
    // expires it after: the copy value is read here because the commit
    // detaches it from the row. A waive close stashes too, so the
    // reviewer's turn ends before the copy goes.
    let waives = request
        .waive_reason
        .as_deref()
        .is_some_and(|reason| !reason.trim().is_empty());
    let mut stashed_copy: Option<JsonValue> = None;
    let outcome = wefton_messages::task_lifecycle::close_task_with_cleanup_changes(
        tasks,
        id,
        actor,
        request.reason.as_deref(),
        force,
        request.waive_reason.as_deref(),
        request.answer_seat.as_deref(),
        |git_cleanup| {
            let receipt = git_cleanup.run()?;
            if let Some(task) = scoped.store().get("tasks", id)?
                && task
                    .fields
                    .get("reviewCopy")
                    .is_some_and(|copy| *copy != JsonValue::Null)
                && matches!(task.fields.get("state"), Some(JsonValue::String(value))
            if value == "REPORTED" || (force && matches!(value.as_str(), "ASSIGNED" | "IN_PROGRESS")))
            {
                // A forced cancel only stashes its copy here: it
                // commits first, then withdraws and ends turns like the
                // drop, and only then expires. A forced waive close
                // stashes too, so the running reviewer's turn ends
                // before the copy goes. Any other close that completes
                // a report expires at once, as before.
                let reported = matches!(task.fields.get("state"), Some(JsonValue::String(value)) if value == "REPORTED");
                if force && (force_will_cancel(&task) || (reported && waives)) {
                    stashed_copy = task.fields.get("reviewCopy").cloned();
                } else {
                    let copies = wefton_review::review_copy::review_copies(
                        root.clone(),
                        project.to_owned(),
                        Arc::new(wefton_process::clock::NativeClock),
                    );
                    wefton_review::review_copy::expire_review_copy(
                        &copies,
                        id,
                        wefton_review::review_copy::CopyRemovalReason::Cancel,
                        None,
                    )?;
                }
            }
            Ok(receipt)
        },
        anchor_changes.unwrap_or(&[]),
    );
    match outcome {
        Ok(record) => {
            // The cancellation is committed; like the drop, its turns
            // end now. A turn that starts in between reads the cancelled
            // task on its recheck and ends itself; the scan finds the rest.
            if force && force_cancelled_row(scoped.store(), id)? {
                finish_force_cancel(root, project, id, stashed_copy.as_ref())?;
            } else if force && waived_row(scoped.store(), id)? {
                // A forced waive close just committed: its review turns
                // end now, before the stashed copy goes.
                finish_force_done(root, project, id, stashed_copy.as_ref())?;
            }
            Ok(record)
        }
        Err(error) => {
            // A crash after the commit: the same command, given again,
            // finishes the work, as with the drop. The row may carry a
            // partial report, so both refusals of a cancelled row rerun;
            // a DONE waive with live work left reruns too.
            let rerun = force
                && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "task_close_not_reported" || reason == "task_close_partial_requires_force")
                && (force_cancelled_row(scoped.store(), id)?
                    || done_waived_needs_finish(scoped.store(), project, id)?);
            if !rerun {
                return Err(error);
            }
            if force_cancelled_row(scoped.store(), id)? {
                finish_force_cancel(root, project, id, stashed_copy.as_ref())?;
            } else {
                finish_force_done(root, project, id, stashed_copy.as_ref())?;
            }
            wefton_messages::task_lifecycle::get_task(tasks, id)
        }
    }
}

impl StatePorts for ProjectState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn root_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.root_store()
    }
    fn machine_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.machine_store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.inner.project_store(id)
    }
}

impl ProjectState {
    fn select(
        &self,
        collection: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        if collection == "projects" {
            Ok(self.inner.store())
        } else {
            self.inner.project_store(&self.project)
        }
    }
}

impl wefton_state_ports::store::StorePort for ProjectState {
    fn data_root(&self) -> Option<&std::path::Path> {
        self.inner.store().data_root()
    }

    fn protected_audit_batches(
        &self,
    ) -> Option<&dyn wefton_state_ports::store::ProtectedAuditBatches> {
        self.inner
            .project_store_cached(&self.project)?
            .protected_audit_batches()
    }

    fn reservation_timer(&self) -> Option<Arc<dyn wefton_state_ports::store::reservation::Timer>> {
        self.inner
            .project_store_cached(&self.project)?
            .reservation_timer()
    }

    fn run_project_command(
        &self,
        project: &str,
        review: bool,
        decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.select("tasks")?
            .run_project_command(project, review, decides, op)
    }

    fn in_project_command(&self) -> bool {
        self.inner
            .project_store_cached(&self.project)
            .is_some_and(|store| store.in_project_command())
    }

    fn get(
        &self,
        c: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.select(c)?.get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.select(c)?.list(c, p)
    }
    fn list_bounded(
        &self,
        c: &str,
        p: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        max_matches: usize,
        max_scanned: usize,
    ) -> Result<
        wefton_state_ports::store::Bounded<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        self.select(c)?.list_bounded(c, p, max_matches, max_scanned)
    }
    fn insert(
        &self,
        c: &str,
        r: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        self.select(c)?.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        )
            -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        self.select(c)?.update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        self.select(c)?.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        self.select(c)?.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        dry: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.select(c)?.prune(c, p, dry)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        f: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        self.select(c)?.archive_and_prune(c, a, p, f)
    }
    fn commit_audited(
        &self,
        c: &[wefton_state_ports::store::AuditedChange],
        o: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.select("tasks")?.commit_audited(c, o)
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.select("tasks")?.commit_batch(changes)
    }
    fn commit_audited_at_head(
        &self,
        c: &[wefton_state_ports::store::AuditedChange],
        o: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.select("tasks")?.commit_audited_at_head(c, o)
    }
    fn acquire_file_lock(
        &self,
        p: &std::path::Path,
        o: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.select("tasks")?.acquire_file_lock(p, o)
    }
}

#[cfg(test)]
mod close_reprepare_tests {
    use super::*;
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES;

    fn timer() -> (tempfile::TempDir, wefton_storage::st_store::FileStore) {
        let root = tempfile::tempdir().unwrap();
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: root.path().join("projects").join("p1"),
                lock_timeout: std::time::Duration::from_secs(1),
                max_cache_bytes: 0,
            });
        (root, store)
    }

    fn chain_conflict() -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: "ledger-chain/entry:task-1:0000000000 already exists".to_string(),
            details: Default::default(),
        }
    }

    fn refusal() -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: "task task-1 is READY; close is only for REPORTED tasks".to_string(),
            details: Default::default(),
        }
    }

    /// A rival takes the prepared number twice: the anchor is prepared
    /// again each time and the third close wins; nothing else runs again.
    #[test]
    fn close_runs_again_on_a_moved_chain_only() {
        let (_root, timer) = timer();
        let mut prepares = 0u32;
        let mut closes = 0u32;
        let closed = close_with_reprepared_anchor(
            &timer,
            &mut || {
                prepares += 1;
                Ok(Vec::new())
            },
            |_| {
                closes += 1;
                if closes < 3 {
                    Err(chain_conflict())
                } else {
                    Ok("closed")
                }
            },
        )
        .expect("the third close wins");
        assert_eq!(closed, "closed");
        assert_eq!((prepares, closes), (3, 3), "prepare again per lost number");
    }

    /// A refused close is not a moved chain: it returns at once, with no
    /// second prepare and no true sentence.
    #[test]
    fn close_refusal_returns_at_once() {
        let (_root, timer) = timer();
        let mut prepares = 0u32;
        let error = close_with_reprepared_anchor(
            &timer,
            &mut || {
                prepares += 1;
                Ok(Vec::new())
            },
            |_| Err::<(), _>(refusal()),
        )
        .expect_err("the refusal returns");
        assert_eq!(prepares, 1, "no second prepare");
        assert_eq!(error.message, refusal().message);
    }

    /// A prepare that fails (a broken chain) returns at once: preparing
    /// again cannot fix it.
    #[test]
    fn prepare_failure_returns_at_once() {
        let (_root, timer) = timer();
        let mut closes = 0u32;
        let error = close_with_reprepared_anchor(&timer, &mut || Err(refusal()), |_| {
            closes += 1;
            Ok(())
        })
        .expect_err("the prepare error returns");
        assert_eq!(closes, 0, "no close without an anchor");
        assert_eq!(error.message, refusal().message);
    }

    /// Every try loses its number: the person reads one true sentence,
    /// never the store's row text.
    #[test]
    fn close_exhaustion_is_one_true_sentence() {
        let (_root, timer) = timer();
        let mut prepares = 0u32;
        let error = close_with_reprepared_anchor(
            &timer,
            &mut || {
                prepares += 1;
                Ok(Vec::new())
            },
            |_| Err::<(), _>(chain_conflict()),
        )
        .expect_err("every try loses its number");
        assert_eq!(prepares, CHAIN_WRITE_TRIES as u32, "bounded tries");
        assert!(
            !error.message.contains("ledger-chain/"),
            "no store text: {}",
            error.message
        );
        assert_eq!(
            error.message,
            "Another writer kept updating this task's review ledger; nothing was written, try the write again",
        );
    }
}
