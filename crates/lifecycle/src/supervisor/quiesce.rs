use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{
    LifecycleEvent, LifecycleEventKind, RecoveryFlushRequest, RecoveryFlushStatus,
};
use wefton_contracts::platform_tree_records::{
    TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::host_work::{OpenWork, WorkDrain, WorkKind};
use wefton_state_ports::store::{InsertRecord, LockOptions, StatePorts};

use super::liveness;
use super::registry::{
    TREES_COLLECTION, decode_tree, list_registered_tree_entries, project_of, refusal,
    registry_lock_path, same_registered_owner, stable_hex_hash, untrack_local,
};
use super::{QuiesceResult, StopIntentReason, shutdown_ceiling_ms};

type Result<T> = std::result::Result<T, WeftonError>;

pub const OPEN_WORK_PENDING: &str = "lifecycle_open_work_pending";
pub const WORK_DRAIN_TIMEOUT_MS: u64 = 30_000;
const MAX_QUIESCE_TREES: usize = 1024;

impl super::Supervisor {
    pub fn close_work_admission(
        &self,
        scope: &PlatformScope,
        only_if_idle: bool,
    ) -> Result<Option<Box<dyn WorkDrain>>> {
        self._state
            .project_store(project_of(scope)?)?
            .close_host_work_admission(only_if_idle)
    }
}

fn open_work_error(pending: &[OpenWork]) -> WeftonError {
    let describe = |work: &OpenWork, zh| {
        let kind = match (work.kind, zh) {
            (WorkKind::Turn, false) => "turn",
            (WorkKind::Settlement, false) => "settlement",
            (WorkKind::Cleanup, false) => "cleanup",
            (WorkKind::Flush, false) => "flush",
            (WorkKind::Turn, true) => "回合",
            (WorkKind::Settlement, true) => "結算",
            (WorkKind::Cleanup, true) => "清理",
            (WorkKind::Flush, true) => "寫入",
        };
        format!("{kind} {}", work.id)
    };
    let list = |zh| {
        pending
            .iter()
            .map(|work| describe(work, zh))
            .collect::<Vec<_>>()
            .join(", ")
    };
    refusal(
        ErrorCode::Conflict,
        &format!(
            "Shutdown deadline reached with work still open ({})",
            list(false)
        ),
        &format!("已達關機期限，仍有工作未完成（{}）", list(true)),
        OPEN_WORK_PENDING,
    )
}

pub(crate) fn wait_for_work(
    drain: Option<&dyn WorkDrain>,
    clock: &dyn ClockPort,
    remaining: impl Fn() -> Duration,
) -> Result<()> {
    let Some(drain) = drain else { return Ok(()) };
    let mut allowance = remaining();
    loop {
        let pending = drain.pending()?;
        if pending.is_empty() {
            return Ok(());
        }
        let left = remaining().min(allowance);
        if left.is_zero() {
            return Err(open_work_error(&pending));
        }
        let step_ms = left.as_millis().clamp(1, 15) as u64;
        allowance = allowance.saturating_sub(Duration::from_millis(step_ms));
        clock.sleep(step_ms);
    }
}

const STOP_INTENT_COLLECTION: &str = "lifecycle-stop-intent";
const STOP_INTENT_RECORD: &str = "current";

fn stop_intent_lock_path(project: &str) -> PathBuf {
    PathBuf::from(format!(
        "lifecycle-stop-intent-{}.lock",
        stable_hex_hash(project)
    ))
}

#[derive(Debug, Clone)]
pub(crate) struct StopIntentState {
    pub(crate) revision: u64,
    pub(crate) active: bool,
}

pub(crate) fn read_stop_intent(
    state: &dyn StatePorts,
    scope: &PlatformScope,
) -> Result<StopIntentState> {
    let Some(project) = scope.project_id.as_deref().filter(|p| !p.is_empty()) else {
        return Ok(StopIntentState {
            revision: 0,
            active: false,
        });
    };
    let store = state.project_store(project)?;
    let Some(row) = store.get(STOP_INTENT_COLLECTION, STOP_INTENT_RECORD)? else {
        return Ok(StopIntentState {
            revision: 0,
            active: false,
        });
    };
    let revision = match row.fields.get("revision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
        _ => {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "corrupt stop intent record",
                "損毀的停止意圖記錄",
                "lifecycle_stop_intent_corrupt",
            ));
        }
    };
    let Some(&JsonValue::Bool(active)) = row.fields.get("active") else {
        return Err(refusal(
            ErrorCode::IntegrityFailure,
            "corrupt stop intent record",
            "損毀的停止意圖記錄",
            "lifecycle_stop_intent_corrupt",
        ));
    };
    Ok(StopIntentState { revision, active })
}

pub(super) fn write_stop_intent(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    active: bool,
    reason: &str,
) -> Result<u64> {
    with_stop_lock(state, scope, |current| {
        commit_stop(state, scope, current.revision, active, reason, None)
    })
}

// Lock order: events or relaunch ledger, stop intent, then the held
// claim for the guarded insert. No recovery or process calls under this lock.
pub(crate) fn with_stop_lock<T>(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    body: impl FnOnce(StopIntentState) -> Result<T>,
) -> Result<T> {
    let project = project_of(scope)?;
    let options = LockOptions {
        timeout: Duration::from_millis(2_000),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock = state
        .store()
        .acquire_file_lock(&stop_intent_lock_path(project), &options)?;
    let outcome = read_stop_intent(state, scope).and_then(body);
    lock.release()?;
    outcome
}

fn commit_stop(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    prev: u64,
    active: bool,
    reason: &str,
    event_id: Option<&str>,
) -> Result<u64> {
    let store = state.project_store(project_of(scope)?)?;
    let row = store.get(STOP_INTENT_COLLECTION, STOP_INTENT_RECORD)?;
    let next = prev.checked_add(1).ok_or_else(|| {
        refusal(
            ErrorCode::IntegrityFailure,
            "stop intent revision overflow",
            "停止意圖版本溢位",
            "lifecycle_stop_intent_overflow",
        )
    })?;
    let mut fields = BTreeMap::from([
        (
            "revision".into(),
            JsonValue::Number(JsonNumber::Unsigned(next)),
        ),
        ("active".into(), JsonValue::Bool(active)),
        ("reason".into(), JsonValue::String(reason.into())),
    ]);
    if let Some(id) = event_id {
        fields.insert("eventId".into(), JsonValue::String(id.into()));
    }
    if let Some(existing) = row {
        store.update(
            STOP_INTENT_COLLECTION,
            STOP_INTENT_RECORD,
            Some(existing.version),
            &mut |rec| {
                rec.fields = fields.clone();
                Ok(None)
            },
        )?;
    } else {
        store.insert(
            STOP_INTENT_COLLECTION,
            &InsertRecord {
                id: STOP_INTENT_RECORD.into(),
                fields,
            },
        )?;
    }
    Ok(next)
}

// Check the launch's original revision in the same critical section as
// publication. A failed readiness write must leave an active stop untouched.
pub fn publish_service_ready(
    supervisor: &super::Supervisor,
    scope: &PlatformScope,
    expected: u64,
    resume: bool,
    publish: impl FnOnce() -> Result<()>,
) -> Result<u64> {
    let state = supervisor._state.as_ref();
    with_stop_lock(state, scope, |current| {
        if current.revision != expected || (current.active && !resume) {
            return Err(refusal(
                ErrorCode::Conflict,
                "service start superseded by stop intent",
                "停止意圖已取代服務啟動",
                "lifecycle_start_superseded",
            ));
        }
        publish()?;
        if current.active {
            commit_stop(state, scope, current.revision, false, "resume", None)
        } else {
            Ok(current.revision)
        }
    })
}

/// Restore the stop if startup failed after resuming it, fenced by the
/// revision owned by this startup.
pub fn restore_stop_after_start_failure(
    supervisor: &super::Supervisor,
    scope: &PlatformScope,
    expected: u64,
) -> Result<()> {
    let state = supervisor._state.as_ref();
    with_stop_lock(state, scope, |current| {
        if current.revision == expected && !current.active {
            commit_stop(state, scope, current.revision, true, "startup_failed", None)?;
        }
        Ok(())
    })
}

pub(super) fn dispatch_stop(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    expected: u64,
    event_id: &str,
) -> Result<u64> {
    with_stop_lock(state, scope, |current| {
        if current.active
            && Some(current.revision) == expected.checked_add(1)
            && state
                .project_store(project_of(scope)?)?
                .get(STOP_INTENT_COLLECTION, STOP_INTENT_RECORD)?
                .is_some_and(|r| {
                    r.fields.get("eventId") == Some(&JsonValue::String(event_id.into()))
                })
        {
            return Ok(current.revision);
        }
        if current.revision != expected {
            return Err(refusal(
                ErrorCode::Conflict,
                "stop event superseded",
                "停止事件已被取代",
                "lifecycle_quiesce_stale_stop_intent",
            ));
        }
        if current.active {
            return Ok(current.revision);
        }
        commit_stop(
            state,
            scope,
            current.revision,
            true,
            "intentional_stop",
            Some(event_id),
        )
    })
}

pub(super) fn stop_reason_str(reason: &StopIntentReason) -> &'static str {
    match reason {
        StopIntentReason::AppExit => "app_exit",
        StopIntentReason::SessionStop => "session_stop",
        StopIntentReason::TaskCancel => "task_cancel",
        StopIntentReason::UserPause => "user_pause",
    }
}

pub(super) fn quiesce_excluding(
    supervisor: &super::Supervisor,
    event: &LifecycleEvent,
    exclude_tree_id: Option<&str>,
) -> Result<QuiesceResult> {
    execute(supervisor, event, exclude_tree_id, false)?.ok_or_else(|| {
        refusal(
            ErrorCode::IntegrityFailure,
            "missing flush evidence",
            "缺少寫入證明",
            "lifecycle_quiesce_flush_unconfirmed",
        )
    })
}

pub(super) fn execute(
    supervisor: &super::Supervisor,
    event: &LifecycleEvent,
    exclude_tree_id: Option<&str>,
    resume_event: bool,
) -> Result<Option<QuiesceResult>> {
    execute_with_admission(supervisor, event, exclude_tree_id, resume_event, false)
}

pub(crate) fn execute_with_admission(
    supervisor: &super::Supervisor,
    event: &LifecycleEvent,
    exclude_tree_id: Option<&str>,
    resume_event: bool,
    admission_closed: bool,
) -> Result<Option<QuiesceResult>> {
    let state = supervisor._state.as_ref();
    let process = supervisor._process.as_ref();
    let clock = crate::relaunch_ledger::ledger_clock(&supervisor._ledger);
    let clock = clock.as_ref();
    let recovery = supervisor._recovery.as_ref();
    let local = &supervisor.local_trees;
    let project = project_of(&event.scope)?;
    if event.event_id.is_empty() || event.request_id.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "quiesce event requires event_id and request_id",
            "靜止事件需要 event_id 與 request_id",
            "lifecycle_quiesce_invalid_event",
        ));
    }
    if !matches!(
        event.event,
        LifecycleEventKind::SuspendNotice
            | LifecycleEventKind::ShutdownNotice
            | LifecycleEventKind::SignOut
            | LifecycleEventKind::IntentionalStop
            | LifecycleEventKind::AppFailure
    ) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "quiesce requires a stop or shutdown lifecycle event",
            "靜止僅接受停止或關機生命週期事件",
            "lifecycle_quiesce_invalid_event",
        ));
    }
    if event.clock_evidence == ClockEvidence::Unconfirmed
        || event
            .notice_deadline
            .as_ref()
            .is_some_and(|d| d.clock_evidence == ClockEvidence::Unconfirmed)
    {
        return Err(refusal(
            ErrorCode::Conflict,
            "quiesce refused because clock evidence is unconfirmed",
            "因時鐘證據未確認而拒絕靜止",
            "lifecycle_quiesce_clock_unconfirmed",
        ));
    }
    let ceiling = if admission_closed || event.event == LifecycleEventKind::AppFailure {
        shutdown_ceiling_ms()
    } else {
        WORK_DRAIN_TIMEOUT_MS
    };
    let budget_ms = match &event.notice_deadline {
        Some(notice) => {
            if notice.remaining_ms == 0 {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "quiesce notice deadline already expired",
                    "靜止通知截止時間已過期",
                    "lifecycle_quiesce_deadline_expired",
                ));
            }
            notice.remaining_ms.min(ceiling)
        }
        None => ceiling,
    };
    let elapsed = clock.elapsed_origin();
    let authoritative = read_stop_intent(state, &event.scope)?;
    if event.stop_intent_revision < authoritative.revision {
        return Err(refusal(
            ErrorCode::Conflict,
            "quiesce event has stale stop intent revision",
            "靜止事件的停止意圖版本已過期",
            "lifecycle_quiesce_stale_stop_intent",
        ));
    }
    if event.event == LifecycleEventKind::IntentionalStop && !authoritative.active {
        return Err(refusal(
            ErrorCode::Conflict,
            "intentional stop quiesce requires an active persisted stop intent",
            "主動停止靜止需要已持久化且作用中的停止意圖",
            "lifecycle_quiesce_stop_intent_not_active",
        ));
    }

    // One monotonic shutdown deadline starting when quiesce begins (never charged to session age).
    let absolute_not_after_utc = event
        .notice_deadline
        .as_ref()
        .and_then(|d| d.absolute_not_after_utc);
    let remaining = || {
        let mut rem = Duration::from_millis(budget_ms).saturating_sub(elapsed());
        if let Some(end) = absolute_not_after_utc {
            rem = rem.min(end.duration_since(clock.now()).unwrap_or_default());
        }
        rem
    };
    let remaining_deadline = |phase: &str| -> Result<PlatformDeadline> {
        let rem = u64::try_from(remaining().as_millis()).unwrap_or(u64::MAX);
        if rem == 0 {
            return Err(refusal(
                ErrorCode::Conflict,
                "quiesce shutdown deadline expired",
                "靜止關機截止時間已過期",
                "lifecycle_quiesce_deadline_expired",
            ));
        }
        Ok(PlatformDeadline {
            operation_id: format!("quiesce:{}", event.event_id),
            phase: phase.into(),
            remaining_ms: rem,
            absolute_not_after_utc,
            clock_evidence: event.clock_evidence.clone(),
        })
    };

    let drain = if admission_closed {
        None
    } else {
        let drain = supervisor.close_work_admission(&event.scope, false)?;
        wait_for_work(drain.as_deref(), clock, remaining)?;
        drain
    };
    let entries: Vec<_> =
        list_registered_tree_entries(state, &event.scope, Some(MAX_QUIESCE_TREES))?
            .into_iter()
            .filter(|(tree, _)| exclude_tree_id.is_none_or(|ex| tree.tree_id != ex))
            .collect();
    let owner_epoch = entries
        .iter()
        .map(|(t, _)| t.owner_epoch)
        .max()
        .unwrap_or(1);

    // A loop retry can reuse the last durable flush for the same surviving
    // registrations. A different attempt, claim or store version must flush.
    let checkpoint = if resume_event {
        Some(super::events::flush_checkpoint(state, event, &entries)?)
    } else {
        None
    };
    let flush = if checkpoint.as_ref().is_some_and(|c| c.done) {
        None
    } else {
        let flush_deadline = remaining_deadline("quiesce_flush")?;
        let flush_request = RecoveryFlushRequest {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: event.request_id.clone(),
            scope: event.scope.clone(),
            reason_code: event.reason_code.clone(),
            event_id: event.event_id.clone(),
            owner_epoch,
            work_ids: if entries.is_empty() {
                vec![format!("quiesce:{}", event.event_id)]
            } else {
                entries
                    .iter()
                    .map(|(tree, _)| tree.work_identity_ref.clone())
                    .collect()
            },
            stop_intent_revision: event.stop_intent_revision.max(authoritative.revision),
            notice_deadline: event.notice_deadline.clone(),
            deadline: flush_deadline,
            cancel_ref: format!("quiesce:{}", event.event_id),
        };
        let flush = recovery.flush(&flush_request)?;
        remaining_deadline("quiesce_after_flush")?;
        let flush_timed_out = flush.status == RecoveryFlushStatus::Pending
            && flush
                .pending_operation_ids
                .iter()
                .any(|id| id == &format!("flush:{}", flush_request.request_id));
        if !matches!(
            flush.status,
            RecoveryFlushStatus::Durable | RecoveryFlushStatus::Pending
        ) || flush_timed_out
            || !flush.unconfirmed_tree_ids.is_empty()
        {
            let mut err = refusal(
                ErrorCode::Conflict,
                "recovery flush was incomplete or unconfirmed during quiesce; retry state retained",
                "靜止期間復原寫入未完成或未確認；已保留重試狀態",
                "lifecycle_quiesce_flush_unconfirmed",
            );
            err.details.insert(
                "flush_status".into(),
                JsonValue::String(format!("{:?}", flush.status)),
            );
            return Err(err);
        }

        if let Some(checkpoint) = checkpoint
            && flush.status == RecoveryFlushStatus::Durable
        {
            checkpoint.record()?;
        }
        Some(flush)
    };
    let close_mode = if event.event == LifecycleEventKind::AppFailure {
        TreeCloseMode::Cancel
    } else {
        TreeCloseMode::Drain
    };
    let mut closed = Vec::with_capacity(entries.len());
    for (tree, expected_version) in entries {
        let close_deadline = remaining_deadline("quiesce_close")?;
        let close_req = TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: event.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: event.reason_code.clone(),
            tree: tree.clone(),
            mode: close_mode.clone(),
            reason: format!("quiesce:{:?}", event.event),
            deadline: close_deadline,
            cancel_ref: format!("quiesce:{}", event.event_id),
        };
        let result: TreeCloseResult = liveness::tree_close(process, clock, &close_req);
        if matches!(
            result.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        ) {
            let lock_deadline = remaining_deadline("quiesce_delete_lock")?;
            let lock_wait_ms = lock_deadline.remaining_ms.min(2000);
            let lock_options = LockOptions {
                timeout: Duration::from_millis(lock_wait_ms),
                ..wefton_state_ports::store::default_lock_options()
            };
            let lock = state
                .store()
                .acquire_file_lock(&registry_lock_path(project), &lock_options)?;
            let delete_outcome = (|| -> Result<()> {
                let _ = remaining_deadline("quiesce_delete_commit")?;
                let store = state.project_store(project)?;
                let Some(current_row) = store.get(TREES_COLLECTION, &tree.tree_id)? else {
                    untrack_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
                    return Ok(());
                };
                let current_tree = decode_tree(&current_row)?;
                if current_row.version != expected_version
                    || !same_registered_owner(&current_tree, &tree)
                {
                    return Err(refusal(
                        ErrorCode::Conflict,
                        "registered process tree owner changed during quiesce",
                        "靜止期間已註冊的處理程序樹擁有者已變更",
                        "lifecycle_quiesce_tree_owner_changed",
                    ));
                }
                let _ = store.delete(TREES_COLLECTION, &tree.tree_id, Some(current_row.version))?;
                untrack_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
                Ok(())
            })();
            let rel_res = lock.release();
            match (delete_outcome, rel_res) {
                (Ok(()), Ok(())) => closed.push(result),
                (Err(err), _) => return Err(err),
                (Ok(()), Err(err)) => return Err(err),
            }
        } else {
            let mut err = refusal(
                ErrorCode::Conflict,
                "tree cleanup unconfirmed during quiesce; retry state retained",
                "靜止期間樹清理未確認；已保留重試狀態",
                "lifecycle_quiesce_cleanup_unconfirmed",
            );
            err.details
                .insert("tree_id".into(), JsonValue::String(tree.tree_id.clone()));
            return Err(err);
        }
    }

    // Serialize the last snapshot with registration, including for an empty
    // initial snapshot. A late launch must be accounted for on retry.
    let budget = remaining_deadline("quiesce_final_check")?;
    let lock = state.store().acquire_file_lock(
        &registry_lock_path(project),
        &LockOptions {
            timeout: Duration::from_millis(budget.remaining_ms.min(2000)),
            ..wefton_state_ports::store::default_lock_options()
        },
    )?;
    let remaining_trees =
        list_registered_tree_entries(state, &event.scope, Some(MAX_QUIESCE_TREES))?;
    lock.release()?;
    if remaining_trees
        .iter()
        .any(|(tree, _)| Some(tree.tree_id.as_str()) != exclude_tree_id)
    {
        return Err(refusal(
            ErrorCode::Conflict,
            "new process tree during shutdown",
            "關機期間新增處理程序樹",
            "lifecycle_quiesce_tree_owner_changed",
        ));
    }
    wait_for_work(drain.as_deref(), clock, remaining)?;
    remaining_deadline("quiesce_complete")?;
    Ok(flush.map(|flush| QuiesceResult {
        flush,
        close: closed,
    }))
}
