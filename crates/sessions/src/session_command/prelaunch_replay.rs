use super::{SessionCoordinator, stall_dispatch::epoch_ms, turn_context_error};
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_contracts::stall_zero::{
    DispatchClaimV1, DispatchOrigin, DispatchPhase, PrelaunchReplayV1, TurnSourceV1,
};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::stall_zero::{
    DispatchLedger, PRELAUNCH_REPLAY, REPLAY_CHILD, insert, read,
};
use wefton_state_ports::store::{AuditedChange, StorePort};

fn stale() -> WeftonError {
    turn_context_error(ErrorCode::Conflict, "continuation_checkpoint_changed")
}

fn matches_policy(spawn: &BackendSpawnRequest, open: &RuntimeOpenRequest) -> bool {
    spawn.scope.os == "linux"
        && open.write_access == RuntimeWriteAccess::Read
        && spawn.policy.work_access == "ro"
        && spawn.policy.network.mode == NetworkMode::None
}

fn checkpoint(
    coordinator: &SessionCoordinator,
    open: &RuntimeOpenRequest,
    project: &str,
) -> Option<(String, String)> {
    let cwd = coordinator._store.filesystem().real_path(&open.cwd).ok()?;
    let whose = super::seat_repo_for(coordinator, project, &cwd);
    let head = coordinator._git_run.clean_head_for_replay(&cwd, &whose)?;
    Some((cwd.to_str()?.into(), head))
}

pub(super) fn verify_queued_child(
    store: &dyn StorePort,
    claim: &DispatchClaimV1,
) -> Result<(), WeftonError> {
    if claim.dispatch.origin != DispatchOrigin::Continuation {
        return Ok(());
    }
    let id = &claim.dispatch.dispatch_id;
    let proof: PrelaunchReplayV1 = read(store, REPLAY_CHILD, id)?.ok_or_else(stale)?;
    let row = store
        .get("messages", &proof.message_id)?
        .ok_or_else(stale)?;
    let parent = DispatchLedger::new(store, &proof.project)
        .read_liveness_snapshot(&proof.dispatch_id)?
        .ok_or_else(stale)?;
    if proof.project != claim.dispatch.project
        || claim.dispatch.parent_id.as_deref() != Some(proof.dispatch_id.as_str())
        || claim.dispatch.message_id.as_deref() != Some(proof.message_id.as_str())
        || proof.message_version.checked_add(1) != Some(row.version)
        || parent.dispatch.phase != DispatchPhase::Ended
        || parent.continuation_id.as_deref() != Some(id.as_str())
        || proof.generation.checked_add(1) != Some(parent.dispatch.generation)
        || proof.task_version != task_version(store, &claim.dispatch.task_id)?
        || proof.model != claim.dispatch.model
        || proof.effort != claim.dispatch.effort
    {
        return Err(stale());
    }
    Ok(())
}

fn task_version(
    store: &dyn StorePort,
    task_id: &Option<String>,
) -> Result<Option<u64>, WeftonError> {
    task_id
        .as_ref()
        .map(|id| {
            store
                .get("tasks", id)?
                .map(|row| row.version)
                .ok_or_else(stale)
        })
        .transpose()
}

pub(super) fn arm(
    coordinator: &SessionCoordinator,
    claim: Option<&DispatchClaimV1>,
    spawn: &BackendSpawnRequest,
    open: &RuntimeOpenRequest,
) -> Result<bool, WeftonError> {
    let Some(claim) = claim else { return Ok(false) };
    let dispatch = &claim.dispatch;
    let store = coordinator._store.project_store(&dispatch.project)?;
    let guarded = matches_policy(spawn, open) && dispatch.grant_requirement.is_none();
    if dispatch.origin == DispatchOrigin::Continuation {
        let proof: PrelaunchReplayV1 =
            read(store, REPLAY_CHILD, &dispatch.dispatch_id)?.ok_or_else(stale)?;
        let row = store
            .get("messages", &proof.message_id)?
            .ok_or_else(stale)?;
        if !guarded
            || proof.policy_revision != spawn.policy.policy_revision
            || proof.agent != spawn.work.agent_id
            || proof.message_version.checked_add(2) != Some(row.version)
            || proof.task_version != task_version(store, &dispatch.task_id)?
            || proof.model.as_deref() != open.model.as_deref()
            || proof.effort != open.effort
            || checkpoint(coordinator, open, &dispatch.project) != Some((proof.cwd, proof.head))
        {
            return Err(stale());
        }
        return Ok(false);
    }
    if !guarded || dispatch.parent_id.is_some() {
        return Ok(false);
    }
    let TurnSourceV1::Message { message_id } = &claim.source else {
        return Ok(false);
    };
    let ledger = DispatchLedger::new(store, &dispatch.project);
    let Some(row) = store.get("messages", message_id)? else {
        return Ok(false);
    };
    if row.fields.get("delivery_state") != Some(&JsonValue::String("ROUTED".into())) {
        return Ok(false);
    }
    let Some((cwd, head)) = checkpoint(coordinator, open, &dispatch.project) else {
        return Ok(false);
    };
    let Ok(task_version) = task_version(store, &dispatch.task_id) else {
        return Ok(false);
    };
    let proof = PrelaunchReplayV1 {
        project: dispatch.project.clone(),
        dispatch_id: dispatch.dispatch_id.clone(),
        generation: dispatch.generation,
        agent: spawn.work.agent_id.clone(),
        message_id: message_id.clone(),
        message_version: row.version,
        armed_at: epoch_ms(coordinator._clock.now()),
        task_version,
        cwd,
        head,
        policy_revision: spawn.policy.policy_revision,
        model: open.model.as_ref().map(|id| id.as_str().to_owned()),
        effort: open.effort.clone(),
    };
    ledger.compare_and_swap(
        &dispatch.dispatch_id,
        dispatch.generation,
        &mut |current| {
            if current.dispatch != *dispatch
                || current.started_at.is_some()
                || current.staged_timeout.is_some()
            {
                return Err(stale());
            }
            Ok(())
        },
        vec![insert(PRELAUNCH_REPLAY, &dispatch.dispatch_id, &proof)?],
    )?;
    Ok(true)
}

pub(super) fn before_spawn(
    coordinator: &SessionCoordinator,
    claim: Option<&DispatchClaimV1>,
    armed: bool,
) -> Result<(), WeftonError> {
    let Some(claim) = claim else { return Ok(()) };
    let id = &claim.dispatch.dispatch_id;
    let store = coordinator._store.project_store(&claim.dispatch.project)?;
    let writes = if armed {
        let row = store.get(PRELAUNCH_REPLAY, id)?.ok_or_else(stale)?;
        vec![AuditedChange::Delete {
            collection: PRELAUNCH_REPLAY.into(),
            id: id.clone(),
            version: row.version,
        }]
    } else {
        Vec::new()
    };
    let now = epoch_ms(coordinator._clock.now());
    DispatchLedger::new(store, &claim.dispatch.project).compare_and_swap(
        id,
        claim.dispatch.generation,
        &mut |current| {
            if current.dispatch != claim.dispatch || current.staged_timeout.is_some() {
                return Err(stale());
            }
            current.lease_until = Some(now.saturating_add(30_000));
            Ok(())
        },
        writes,
    )?;
    Ok(())
}
