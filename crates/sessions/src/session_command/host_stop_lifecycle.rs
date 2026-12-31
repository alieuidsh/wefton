use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{RecoveryFlushRequest, RecoveryFlushStatus};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseStatus, TreeLivenessRequest,
    TreeLivenessStatus,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::tasks_messages::recovery_journal::ATTEMPT_NOT_CURRENT;

use super::SessionCoordinator;

fn work_ref_matches_run(work_ref: &str, run_id: &str) -> bool {
    if run_id.is_empty() {
        return false;
    }
    if work_ref == run_id {
        return true;
    }
    if let Some(rest) = work_ref.strip_prefix("work:")
        && (rest == run_id
            || rest
                .strip_prefix(run_id)
                .is_some_and(|tail| tail.starts_with('/') || tail.starts_with(':')))
    {
        return true;
    }
    work_ref.ends_with(&format!(":{run_id}"))
}

/// A tree belongs to the stop only through the run that was read: the
/// recorded pid, the recorded tree id, or the run's own work reference. In
/// particular no agent-wide match (session prefix, claim prefix, other
/// running runs) may close a successor's tree.
fn tree_belongs_to_run(
    tree: &ProcessTreeIdentity,
    pid: u32,
    running_tree_id: Option<&str>,
    run_id: &str,
) -> bool {
    if pid >= 2 && tree.root_pid == pid {
        return true;
    }
    if let Some(tid) = running_tree_id
        && !tid.is_empty()
        && tree.tree_id == tid
    {
        return true;
    }
    if run_id.is_empty() {
        return false;
    }
    work_ref_matches_run(&tree.work_identity_ref, run_id) || tree.backend_invocation_id == *run_id
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn session_claim_prefix(project_id: &str, agent_id: &str) -> String {
    let resource = format!("session:{project_id}:{agent_id}");
    format!("i04-{}-", fnv1a_hex(&resource))
}

/// Trees registered to exactly this agent: the session tree id or the
/// claim the agent's guard stamped at registration. Only the idle-path
/// recovery may match this widely, when no row identifies a run.
fn tree_belongs_to_agent(tree: &ProcessTreeIdentity, project_id: &str, agent_id: &str) -> bool {
    let session_prefix = format!("session:{project_id}:{agent_id}");
    if tree.tree_id == session_prefix
        || tree
            .tree_id
            .strip_prefix(&session_prefix)
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with('/'))
    {
        return true;
    }
    tree.lifecycle_claim_ref
        .starts_with(&session_claim_prefix(project_id, agent_id))
}

fn fail(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    super::super::host_run_reads::read_error(code, reason, en, zh)
}

/// What a quiesce did: how many trees it closed, and whether the turn had
/// already settled under the stop (its attempt disarmed, its trees dead).
pub(super) struct QuiesceOutcome {
    pub(super) cleaned: usize,
    pub(super) already_ended: bool,
}

/// The recovery flush refuses a disarmed attempt with this error
/// (`recovery_journal_flush.rs`, the selector of a recovery record): the
/// claim row is kept as evidence but the scope no longer points at it. A
/// turn host disarms exactly this way when it settles, including when the
/// stop's own kill made it settle.
fn stale_attempt(error: &WeftonError) -> bool {
    error.code == ErrorCode::IntegrityFailure && error.message.starts_with(ATTEMPT_NOT_CURRENT)
}

fn liveness_probe(
    tree: &ProcessTreeIdentity,
    project_id: &str,
    agent_id: &str,
) -> TreeLivenessRequest {
    TreeLivenessRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: format!("session-stop-liveness:{}", tree.tree_id),
        scope: tree.scope.clone(),
        reason_code: "session_stop".into(),
        tree: tree.clone(),
        fresh: true,
        deadline: PlatformDeadline {
            operation_id: format!("session-stop:{project_id}:{agent_id}"),
            phase: "session_stop_liveness".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
    }
}

/// Whether every matched tree is verifiably dead right now. Anything else —
/// a live tree, a mismatch, an unconfirmed look, a failed probe — answers
/// no, so the caller keeps failing closed as before.
fn all_trees_dead(
    coordinator: &SessionCoordinator,
    matching: &[ProcessTreeIdentity],
    project_id: &str,
    agent_id: &str,
) -> bool {
    for tree in matching {
        let probe = liveness_probe(tree, project_id, agent_id);
        match coordinator._lifecycle.liveness(&probe) {
            Ok(live) if live.status == TreeLivenessStatus::Dead => {}
            _ => return false,
        }
    }
    true
}

pub(super) fn quiesce_stopped_agent(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    run_id: &str,
    running_tree_id: Option<&str>,
) -> Result<QuiesceOutcome, WeftonError> {
    let scope = PlatformScope {
        project_id: Some(project_id.to_owned()),
        ..coordinator._platform_scope.clone()
    };
    // Fail closed on both tree listing and stop-intent revision errors before finalizing any run.
    let all_trees = coordinator._lifecycle.list_registered_trees(&scope)?;
    let stop_rev = coordinator._lifecycle.stop_intent_revision(&scope)?;
    let matching: Vec<_> = all_trees
        .into_iter()
        .filter(|t| tree_belongs_to_run(t, pid, running_tree_id, run_id))
        .collect();
    if matching.is_empty() {
        return Ok(QuiesceOutcome {
            cleaned: 0,
            already_ended: false,
        });
    }
    let event_id = if run_id.is_empty() {
        format!("session-stop:{project_id}:{agent_id}:{pid}")
    } else {
        format!("session-stop:{project_id}:{agent_id}:{run_id}")
    };
    close_matched_trees(
        coordinator,
        project_id,
        agent_id,
        &scope,
        stop_rev,
        matching,
        event_id,
    )
}

/// Idle-path recovery: with no running row or run record behind them, close
/// the trees registered to exactly this agent (a crash between tree
/// registration and the first run record, or a damaged row) instead of
/// reporting idle. Any unconfirmed step fails closed like the run quiesce.
///
/// `recheck` re-reads the caller's row/run state after the scan and refuses
/// when a successor already wrote: the scan is agent-wide by design (it must
/// also catch trees whose row keys are damaged or missing), so a run that
/// started after the caller's check must not be drained. Rows alone cannot
/// clear the snapshot — a successor registers its tree before any row or
/// record exists (the runner spawns first and writes its row after; a direct
/// run writes no runner row at all) — so every matched tree is also probed
/// fresh below and the recovery proceeds only when all probe dead, the same
/// Dead-only rule the lifecycle uses before pruning. Anything else refuses
/// the whole recovery without closing anything; the retry stops the
/// successor once its row or record is visible. Skipped when nothing
/// matched: with no close at risk a concurrent start must not fail the stop.
pub(super) fn quiesce_idle_agent_trees(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    recheck: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<QuiesceOutcome, WeftonError> {
    let scope = PlatformScope {
        project_id: Some(project_id.to_owned()),
        ..coordinator._platform_scope.clone()
    };
    let all_trees = coordinator._lifecycle.list_registered_trees(&scope)?;
    let stop_rev = coordinator._lifecycle.stop_intent_revision(&scope)?;
    let matching: Vec<_> = all_trees
        .into_iter()
        .filter(|t| tree_belongs_to_agent(t, project_id, agent_id))
        .collect();
    if matching.is_empty() {
        return Ok(QuiesceOutcome {
            cleaned: 0,
            already_ended: false,
        });
    }
    recheck()?;
    for tree in &matching {
        let probe = liveness_probe(tree, project_id, agent_id);
        match coordinator._lifecycle.liveness(&probe) {
            Ok(live) => match live.status {
                TreeLivenessStatus::Dead => {}
                TreeLivenessStatus::AliveMatch => return Err(super::still_running_error()),
                TreeLivenessStatus::IdentityMismatch => {
                    return Err(super::ownership_changed_error());
                }
                // The supervisor answers a failed look with "unconfirmed", not
                // with an error: that is not knowing either. Its cause travels
                // in the refusal details.
                TreeLivenessStatus::Unconfirmed => {
                    return Err(super::liveness_unknown_with_cause(live.cause.as_deref()));
                }
            },
            Err(cause) => return Err(super::liveness_unknown_error(Some(&cause))),
        }
    }
    close_matched_trees(
        coordinator,
        project_id,
        agent_id,
        &scope,
        stop_rev,
        matching,
        format!("session-stop:{project_id}:{agent_id}:idle"),
    )
}

/// Close dead trees and drop their registrations, exactly as the flushed
/// path does. Only called with trees a fresh probe just found dead, so no
/// live successor can be among them.
fn close_and_deregister(
    coordinator: &SessionCoordinator,
    agent_id: &str,
    matching: Vec<ProcessTreeIdentity>,
    event_id: &str,
    remaining_deadline: &dyn Fn(&str) -> Result<PlatformDeadline, WeftonError>,
) -> Result<usize, WeftonError> {
    let mut cleaned = 0usize;
    for tree in matching {
        let close_req = TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: event_id.to_owned(),
            scope: tree.scope.clone(),
            reason_code: "session_stop".into(),
            tree: tree.clone(),
            mode: TreeCloseMode::Drain,
            reason: format!("session_stop:{agent_id}"),
            deadline: remaining_deadline("session_stop_close")?,
            cancel_ref: event_id.to_owned(),
        };
        let closed = coordinator._lifecycle.close(&close_req)?;
        if !matches!(
            closed.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        ) {
            return Err(fail(
                ErrorCode::Conflict,
                "lifecycle_quiesce_cleanup_unconfirmed",
                "agent tree cleanup unconfirmed during session stop; retry state retained",
                "工作階段停止期間代理處理程序樹清理未確認；已保留重試狀態",
            ));
        }
        // Per LifecycleService::deregister_tree contract, Ok(true) = removed and Ok(false) = already absent;
        // any owner mismatch or failure returns Err and preserves retry state.
        let _ = coordinator._lifecycle.deregister_tree(&tree)?;
        cleaned += 1;
    }
    Ok(cleaned)
}

#[allow(clippy::too_many_arguments)]
fn close_matched_trees(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    scope: &PlatformScope,
    stop_rev: u64,
    matching: Vec<ProcessTreeIdentity>,
    event_id: String,
) -> Result<QuiesceOutcome, WeftonError> {
    let boot_identity = coordinator
        ._clock
        .boot_identity()
        .ok()
        .filter(|b| !b.is_empty());
    if boot_identity.is_none() {
        return Err(fail(
            ErrorCode::Conflict,
            "lifecycle_quiesce_clock_unconfirmed",
            "session stop cleanup refused because clock evidence is unconfirmed",
            "因時鐘證據未確認而拒絕工作階段停止清理",
        ));
    }

    let elapsed = coordinator._clock.elapsed_origin();
    let budget_ms: u64 = 5_000;
    let remaining_deadline = |phase: &str| -> Result<PlatformDeadline, WeftonError> {
        let used = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
        let rem = budget_ms.saturating_sub(used);
        if rem == 0 {
            return Err(fail(
                ErrorCode::Conflict,
                "lifecycle_quiesce_deadline_expired",
                "session stop lifecycle cleanup deadline expired",
                "工作階段停止生命週期清理截止時間已過期",
            ));
        }
        Ok(PlatformDeadline {
            operation_id: format!("session-stop:{project_id}:{agent_id}"),
            phase: phase.into(),
            remaining_ms: rem,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        })
    };

    let work_ids: Vec<String> = matching
        .iter()
        .map(|t| t.work_identity_ref.clone())
        .collect();
    let owner_epoch = matching.iter().map(|t| t.owner_epoch).max().unwrap_or(1);
    let flush_req = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: event_id.clone(),
        scope: scope.clone(),
        reason_code: "session_stop".into(),
        event_id: event_id.clone(),
        owner_epoch,
        work_ids,
        stop_intent_revision: stop_rev,
        notice_deadline: None,
        deadline: remaining_deadline("session_stop_flush")?,
        cancel_ref: event_id.clone(),
    };
    let already_ended =
        match crate::sessions::recovery_provider::flush(&flush_req, coordinator._messages.as_ref())
        {
            Ok(flush) => {
                let flush_timed_out = flush.status == RecoveryFlushStatus::Pending
                    && flush
                        .pending_operation_ids
                        .iter()
                        .any(|id| id == &format!("flush:{}", flush_req.request_id));
                if !matches!(
                    flush.status,
                    RecoveryFlushStatus::Durable | RecoveryFlushStatus::Pending
                ) || flush_timed_out
                    || !flush.unconfirmed_tree_ids.is_empty()
                {
                    let mut err = fail(
                        ErrorCode::Conflict,
                        "lifecycle_quiesce_flush_unconfirmed",
                        "session stop recovery flush was incomplete or unconfirmed",
                        "工作階段停止復原寫入未完成或未確認",
                    );
                    err.details.insert(
                        "flush_status".into(),
                        JsonValue::String(format!("{:?}", flush.status)),
                    );
                    return Err(err);
                }
                false
            }
            // The turn settled under the stop — most often because the stop's
            // own kill made its host settle — and disarmed its attempt, so the
            // flush has nothing to make durable. That is a success, but only
            // when every matched tree is verifiably dead: a live tree may
            // belong to a successor, and then the stop keeps failing closed
            // with this same error. Any other flush error is unchanged.
            Err(error) if stale_attempt(&error) => {
                if !all_trees_dead(coordinator, &matching, project_id, agent_id) {
                    return Err(error);
                }
                true
            }
            Err(error) => return Err(error),
        };

    let cleaned = close_and_deregister(
        coordinator,
        agent_id,
        matching,
        &event_id,
        &remaining_deadline,
    )?;
    Ok(QuiesceOutcome {
        cleaned,
        already_ended,
    })
}
