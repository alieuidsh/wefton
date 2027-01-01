use super::*;
use wefton_state_ports::stall_zero::{PRELAUNCH_REPLAY, REPLAY_CHILD};

pub(super) fn receipt(
    store: &dyn StorePort,
    snapshot: &LivenessSnapshotV1,
) -> Result<Option<(StoredRecord, PrelaunchReplayV1)>, WeftonError> {
    let parent = &snapshot.dispatch;
    if parent.phase != DispatchPhase::Running
        || parent.parent_id.is_some()
        || parent.origin == DispatchOrigin::Continuation
        || parent.grant_requirement.is_some()
        || snapshot.last_progress.is_some()
        || snapshot.resolved.as_ref().is_some_and(|r| r.write)
        || snapshot.continuation_id.is_some()
    {
        return Ok(None);
    }
    let Some(row) = store.get(PRELAUNCH_REPLAY, &parent.dispatch_id)? else {
        return Ok(None);
    };
    let proof: PrelaunchReplayV1 = decode(&row)?;
    if proof.project != parent.project
        || proof.dispatch_id != parent.dispatch_id
        || proof.generation != parent.generation
        || proof.armed_at < parent.created_at
        || parent.message_id.as_deref() != Some(proof.message_id.as_str())
        || !matches!(&snapshot.source, Some(TurnSourceV1::Message { message_id }) if message_id == &proof.message_id)
    {
        return Ok(None);
    }
    Ok(Some((row, proof)))
}

// gitrepo-reviewed: continue_once
// The watchdog takes the worktree from the seat record, resolves it,
// matches the recorded replay cwd and uses the verified project folder.
pub(super) fn continue_once(
    runner: &RunnerService,
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    snapshot: &LivenessSnapshotV1,
    (receipt, proof): (StoredRecord, PrelaunchReplayV1),
    now: u64,
) -> Result<bool, WeftonError> {
    let parent = &snapshot.dispatch;
    let Some(mut message) = store.get("messages", &proof.message_id)? else {
        return Ok(false);
    };
    let task_version = parent
        .task_id
        .as_ref()
        .map(|id| store.get("tasks", id))
        .transpose()?
        .flatten()
        .map(|task| task.version);
    let seat = store.get("agents", &proof.agent)?;
    let active_seat = seat.as_ref().is_some_and(|seat| {
        field_str(seat, "projectId").as_deref() == Some(&proof.project)
            && matches!(field_str(seat, "status").as_deref(), Some("IDLE" | "BUSY"))
            && !super::super::wake::agent_retired(seat)
    });
    let project = runner._state.root_store().get("projects", &proof.project)?;
    let whose = project
        .as_ref()
        .and_then(|project| match field_str(project, "repo") {
            Some(repo) if std::path::Path::new(&repo).is_absolute() => {
                let verified =
                    wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields)?;
                let worktree = field_str(seat.as_ref()?, "worktree")?;
                let worktree = runner
                    ._state
                    .filesystem()
                    .real_path(std::path::Path::new(&worktree))
                    .ok()?;
                if worktree != std::path::Path::new(&proof.cwd) {
                    return None;
                }
                Some(wefton_foundation::git_repo::GitRepo::seat_record(
                    &worktree, &verified,
                ))
            }
            None => Some(wefton_foundation::git_repo::GitRepo::wefton_made()),
            _ => None,
        });
    if message.version != proof.message_version
        || !active_seat
        || parent.task_id.is_some() != task_version.is_some()
        || proof.task_version != task_version
        || field_str(&message, "project_id").as_deref() != Some(&proof.project)
        || field_str(&message, "to").as_deref() != Some(&proof.agent)
        || field_str(&message, "delivery_state").as_deref() != Some("ROUTED")
        || runner
            .replay_git
            .as_ref()
            .and_then(|git| {
                git.clean_head_for_replay(std::path::Path::new(&proof.cwd), whose.as_ref()?)
            })
            .as_deref()
            != Some(&proof.head)
    {
        return Ok(false);
    }
    let id = format!("continue:{}", parent.dispatch_id);
    let child = DispatchV1 {
        dispatch_id: id.clone(),
        request_id: id.clone(),
        intent_digest: id.clone(),
        target: format!("agent:{}", proof.agent),
        run_id: Some(format!("run:{id}")),
        parent_id: Some(parent.dispatch_id.clone()),
        model: proof.model.clone(),
        effort: proof.effort.clone(),
        origin: DispatchOrigin::Continuation,
        created_at: now,
        admit_by: now.saturating_add(ADMISSION_MAX_MS),
        generation: 1,
        phase: DispatchPhase::Queued,
        ..parent.clone()
    };
    message
        .fields
        .insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
    message.fields.insert("outcome".into(), JsonValue::Null);
    let end = ledger.finish(
        &parent.dispatch_id,
        parent.generation,
        TurnEndEvidenceV1 {
            agent: Some(proof.agent.clone()),
            turn_id: None,
            ended_at: now,
            observed_at: now,
            class: EndClass::TimedOut,
            reason: "timeout_stall".into(),
            need: None,
            cleanup: Some(CleanupV1::VerifiedStopped),
            reply_ref: None,
            result_ref: None,
            turn_outcome: None,
        },
        FinishChanges {
            writes: vec![
                // A spawn must consume this same row before it can run. A
                // concurrent spawn or delivery change aborts the entire batch.
                AuditedChange::Delete {
                    collection: PRELAUNCH_REPLAY.into(),
                    id: receipt.id,
                    version: receipt.version,
                },
                AuditedChange::Replace {
                    collection: "messages".into(),
                    record: message,
                },
                insert(REPLAY_CHILD, &id, &proof)?,
            ],
            child: Some(child),
            audience_owner: true,
        },
    )?;
    Ok(end.evidence.reason == "timeout_stall" && ledger.read_liveness_snapshot(&id)?.is_some())
}
