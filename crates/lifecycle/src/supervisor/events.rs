use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_contracts::platform_policy_records::{ClockReconcileResult, ClockReconcileStatus};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{
    EffectEvidence, LifecycleEvent, LifecycleEventKind, LifecycleEventResult, LifecycleEventStatus,
    LifecycleNextPhase, RecoveryItem, RecoveryReconcileRequest, RecoveryReconcileResult,
    RecoveryReconcileStatus, RelaunchAdmissionResult, RelaunchAdmissionStatus,
    RelaunchAttemptRecord,
};
use wefton_contracts::platform_tree_records::{
    LifecycleClaim, ProcessTreeIdentity, TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_execution_ports::os_events::OsEventSource;
use wefton_feature_ports::lifecycle::LifecycleService;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, LockOptions, StatePorts};

use crate::relaunch_ledger::{self, RelaunchPolicy, default_relaunch_policy};

use super::{
    CoordinatorAdmission, CoordinatorReason, Supervisor, claim, liveness, quiesce as quiesce_mod,
    registry,
};

type Result<T> = std::result::Result<T, WeftonError>;

const EVENTS_COLLECTION: &str = "lifecycle-events";
const EVENTS_STATE_ID: &str = "sequence-state";

fn events_lock_path(project: &str) -> PathBuf {
    PathBuf::from(format!(
        "lifecycle-events-{}.lock",
        registry::stable_hex_hash(project)
    ))
}

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn project_of(scope: &PlatformScope) -> Result<&str> {
    scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            refusal(
                ErrorCode::InvalidInput,
                "lifecycle scope requires a project_id",
                "生命週期範圍需要 project_id",
                "lifecycle_scope_invalid",
            )
        })
}

fn next_phase_for(kind: &LifecycleEventKind) -> LifecycleNextPhase {
    match kind {
        LifecycleEventKind::SuspendNotice
        | LifecycleEventKind::ShutdownNotice
        | LifecycleEventKind::SignOut
        | LifecycleEventKind::IntentionalStop => LifecycleNextPhase::Quiesce,
        LifecycleEventKind::Resume | LifecycleEventKind::EligibleStart => {
            LifecycleNextPhase::Reconcile
        }
        LifecycleEventKind::AppFailure => LifecycleNextPhase::Flush,
    }
}

pub(super) fn dispatch_event(
    state: &dyn StatePorts,
    event: &LifecycleEvent,
) -> Result<LifecycleEventResult> {
    dispatch(state, &mut event.clone(), false)
}

// Direct dispatch is complete once the phase has been handed to the caller.
// The supervisor loop owns execution, and journals a pending phase instead.
fn dispatch(
    state: &dyn StatePorts,
    event: &mut LifecycleEvent,
    execute: bool,
) -> Result<LifecycleEventResult> {
    let project = project_of(&event.scope)?;
    if event.event_id.is_empty() || event.request_id.is_empty() || event.boot_identity.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "lifecycle event requires event_id, request_id, and boot_identity",
            "生命週期事件需要 event_id、request_id 與 boot_identity",
            "lifecycle_event_invalid",
        ));
    }
    let reply = |status, next_phase| LifecycleEventResult {
        interface_revision: event.interface_revision.clone(),
        schema_version: event.schema_version,
        request_id: event.request_id.clone(),
        scope: event.scope.clone(),
        reason_code: event.reason_code.clone(),
        status,
        next_phase,
    };
    if event.clock_evidence == ClockEvidence::Unconfirmed {
        return Ok(reply(
            LifecycleEventStatus::Unconfirmed,
            LifecycleNextPhase::None,
        ));
    }
    let lock_options = LockOptions {
        timeout: Duration::from_millis(2_000),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock = state
        .store()
        .acquire_file_lock(&events_lock_path(project), &lock_options)?;
    let outcome = (|| -> Result<LifecycleEventResult> {
        let store = state.project_store(project)?;
        let seen_key = format!("seen:{}", event.event_id);
        let existing_seen = store.get(EVENTS_COLLECTION, &seen_key)?;
        if let Some(seen) = &existing_seen
            && !matches!(seen.fields.get("completed"), Some(JsonValue::Bool(false)))
        {
            return Ok(reply(
                LifecycleEventStatus::Duplicate,
                LifecycleNextPhase::None,
            ));
        }
        if let Some(pending) = &existing_seen {
            if !execute
                || pending.fields.get("event_sequence")
                    != Some(&JsonValue::Number(JsonNumber::Unsigned(
                        event.event_sequence,
                    )))
                || pending.fields.get("kind")
                    != Some(&JsonValue::String(format!("{:?}", event.event)))
            {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "event execution pending",
                    "事件仍待執行",
                    "lifecycle_event_pending",
                ));
            }
            if let Some(JsonValue::Number(JsonNumber::Unsigned(rev))) =
                pending.fields.get("stop_revision")
            {
                event.stop_intent_revision = *rev;
            }
            return Ok(reply(
                LifecycleEventStatus::Accepted,
                next_phase_for(&event.event),
            ));
        }
        let seq_row = store.get(EVENTS_COLLECTION, EVENTS_STATE_ID)?;
        let (last_seq, last_event_id) = match &seq_row {
            None => (None, None),
            Some(row) => {
                let seq = match row.fields.get("last_sequence") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Some(*v),
                    _ => {
                        return Err(refusal(
                            ErrorCode::IntegrityFailure,
                            "corrupt lifecycle event sequence record",
                            "損毀的生命週期事件序號記錄",
                            "lifecycle_event_state_corrupt",
                        ));
                    }
                };
                let id = match row.fields.get("last_event_id") {
                    Some(JsonValue::String(s)) => Some(s.clone()),
                    _ => None,
                };
                (seq, id)
            }
        };
        let resuming_in_flight = last_event_id.as_deref() == Some(event.event_id.as_str())
            && last_seq == Some(event.event_sequence);
        if !resuming_in_flight
            && let Some(prev) = last_seq
            && event.event_sequence <= prev
        {
            return Ok(reply(LifecycleEventStatus::Stale, LifecycleNextPhase::None));
        }

        if !resuming_in_flight {
            let seq_fields = BTreeMap::from([
                (
                    "last_sequence".into(),
                    JsonValue::Number(JsonNumber::Unsigned(event.event_sequence)),
                ),
                (
                    "last_event_id".into(),
                    JsonValue::String(event.event_id.clone()),
                ),
            ]);
            if let Some(existing) = seq_row {
                store.update(
                    EVENTS_COLLECTION,
                    EVENTS_STATE_ID,
                    Some(existing.version),
                    &mut |rec| {
                        rec.fields = seq_fields.clone();
                        Ok(None)
                    },
                )?;
            } else {
                store.insert(
                    EVENTS_COLLECTION,
                    &InsertRecord {
                        id: EVENTS_STATE_ID.into(),
                        fields: seq_fields,
                    },
                )?;
            }
        }
        if event.event == LifecycleEventKind::IntentionalStop {
            event.stop_intent_revision = quiesce_mod::dispatch_stop(
                state,
                &event.scope,
                event.stop_intent_revision,
                &event.event_id,
            )?;
        }
        let seen_fields = BTreeMap::from([
            ("event_id".into(), JsonValue::String(event.event_id.clone())),
            (
                "event_sequence".into(),
                JsonValue::Number(JsonNumber::Unsigned(event.event_sequence)),
            ),
            ("completed".into(), JsonValue::Bool(!execute)),
            (
                "kind".into(),
                JsonValue::String(format!("{:?}", event.event)),
            ),
            (
                "stop_revision".into(),
                JsonValue::Number(JsonNumber::Unsigned(event.stop_intent_revision)),
            ),
        ]);
        store.insert(
            EVENTS_COLLECTION,
            &InsertRecord {
                id: seen_key,
                fields: seen_fields,
            },
        )?;
        Ok(reply(
            LifecycleEventStatus::Accepted,
            next_phase_for(&event.event),
        ))
    })();
    let rel = lock.release();
    match (outcome, rel) {
        (Ok(res), Ok(())) => Ok(res),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err),
    }
}

pub(super) fn admit_relaunch(
    supervisor: &Supervisor,
    record: &RelaunchAttemptRecord,
) -> Result<RelaunchAdmissionResult> {
    let held_claim = claim::verify_held_for_scope(
        &supervisor._claim,
        supervisor._state.as_ref(),
        &record.scope,
        record.owner_epoch,
    )?;
    let policy = default_relaunch_policy();
    relaunch_ledger::admit_with_policy_under_commit(
        &supervisor._ledger,
        &policy,
        record,
        &held_claim,
        |insert| {
            claim::with_verified_held_claim(
                &supervisor._claim,
                supervisor._state.as_ref(),
                &held_claim,
                |_| insert(),
            )
        },
    )
}

pub(super) fn admit_relaunch_with_policy(
    supervisor: &Supervisor,
    policy: &RelaunchPolicy,
    record: &RelaunchAttemptRecord,
    held_claim: &LifecycleClaim,
) -> Result<RelaunchAdmissionResult> {
    let verified =
        claim::verify_held_claim(&supervisor._claim, supervisor._state.as_ref(), held_claim)?;
    relaunch_ledger::admit_with_policy_under_commit(
        &supervisor._ledger,
        policy,
        record,
        &verified,
        |insert| {
            claim::with_verified_held_claim(
                &supervisor._claim,
                supervisor._state.as_ref(),
                &verified,
                |_| insert(),
            )
        },
    )
}

pub(super) fn request_coordinator(
    supervisor: &Supervisor,
    scope: &PlatformScope,
    reason: CoordinatorReason,
) -> Result<CoordinatorAdmission> {
    let project = project_of(scope)?;
    let intent = quiesce_mod::read_stop_intent(supervisor._state.as_ref(), scope)?;
    if intent.active && reason == CoordinatorReason::WorkArrival {
        return Ok(CoordinatorAdmission::Ineligible);
    }

    let clock = relaunch_ledger::ledger_clock(&supervisor._ledger);
    let trees = registry::list_registered_trees(supervisor._state.as_ref(), scope)?;
    let coordinator_id = format!("coordinator:{project}");
    if let Some(existing) = trees.iter().find(|t| t.tree_id == coordinator_id) {
        let live = liveness::probe_tree_liveness(
            supervisor._process.as_ref(),
            clock.as_ref(),
            &TreeLivenessRequest {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: format!("coord-check:{project}"),
                scope: scope.clone(),
                reason_code: "coordinator_check".into(),
                tree: existing.clone(),
                fresh: true,
                deadline: PlatformDeadline {
                    operation_id: format!("coord-check:{project}"),
                    phase: "coordinator_check".into(),
                    remaining_ms: 2_000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Verified,
                },
            },
        );
        match live.status {
            TreeLivenessStatus::AliveMatch => return Ok(CoordinatorAdmission::Existing),
            TreeLivenessStatus::Dead => {}
            TreeLivenessStatus::IdentityMismatch | TreeLivenessStatus::Unconfirmed => {
                return Ok(CoordinatorAdmission::Unconfirmed);
            }
        }
    }

    let Ok(boot) = clock.boot_identity() else {
        return Ok(CoordinatorAdmission::Unconfirmed);
    };
    if boot.is_empty() {
        return Ok(CoordinatorAdmission::Unconfirmed);
    }
    let owner_epoch =
        claim::current_epoch(supervisor._state.as_ref(), scope, &coordinator_id)?.max(1);
    let history = relaunch_ledger::attempts(&supervisor._ledger, scope)?;
    let policy = default_relaunch_policy();
    let candidate = RelaunchAttemptRecord {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: format!("coord-req:{project}"),
        scope: scope.clone(),
        reason_code: "coordinator_request".into(),
        attempt_id: format!("coord-probe:{project}:{}", history.len() + 1),
        started_at_utc: clock.now(),
        boot_identity: boot,
        owner_epoch,
        admission_status: RelaunchAdmissionStatus::Unconfirmed,
        ledger_revision: 0,
    };
    let clock_res = ClockReconcileResult {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: candidate.request_id.clone(),
        scope: scope.clone(),
        reason_code: "coordinator_request".into(),
        status: ClockReconcileStatus::WithinDeadline,
        remaining_ms: policy.window_ms,
        elapsed_awake_ms: 0,
        elapsed_suspend_ms: 0,
        clock_evidence: ClockEvidence::Verified,
        evidence_ref: None,
    };
    Ok(
        match relaunch_ledger::evaluate_admission(&policy, &history, &candidate, &clock_res) {
            RelaunchAdmissionStatus::Admitted => CoordinatorAdmission::Admitted,
            RelaunchAdmissionStatus::Exhausted => CoordinatorAdmission::Exhausted,
            RelaunchAdmissionStatus::Ineligible => CoordinatorAdmission::Ineligible,
            RelaunchAdmissionStatus::ClockUnconfirmed | RelaunchAdmissionStatus::Unconfirmed => {
                CoordinatorAdmission::Unconfirmed
            }
        },
    )
}

pub(super) fn recover(
    supervisor: &Supervisor,
    request: &RecoveryReconcileRequest,
) -> Result<RecoveryReconcileResult> {
    let project = project_of(&request.scope)?;
    if request.recovery_id.is_empty()
        || request.event_id.is_empty()
        || request.request_id.is_empty()
        || request.owner_epoch == 0
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid recovery reconcile request",
            "無效的復原協調請求",
            "lifecycle_recover_invalid",
        ));
    }
    let intent = quiesce_mod::read_stop_intent(supervisor._state.as_ref(), &request.scope)?;
    if request.stop_intent_revision < intent.revision {
        return Err(refusal(
            ErrorCode::Conflict,
            "stale stop intent revision cannot reconcile recovery",
            "過期的停止意圖版本無法進行復原協調",
            "lifecycle_recover_stale_stop_intent",
        ));
    }

    let clock = relaunch_ledger::ledger_clock(&supervisor._ledger);
    let trees = registry::list_registered_trees(supervisor._state.as_ref(), &request.scope)?;
    let mut local = BTreeMap::new();
    let mut has_unconfirmed = false;
    for tree in trees
        .into_iter()
        .filter(|t| request.work_ids.contains(&t.work_identity_ref))
    {
        let live = liveness::probe_tree_liveness(
            supervisor._process.as_ref(),
            clock.as_ref(),
            &TreeLivenessRequest {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                tree: tree.clone(),
                fresh: true,
                deadline: request.deadline.clone(),
            },
        );
        let reason = match live.status {
            TreeLivenessStatus::Dead => match supervisor.deregister_tree(&tree) {
                Ok(_) => "tree_dead_pruned",
                Err(_) => {
                    has_unconfirmed = true;
                    "tree_dead_prune_failed"
                }
            },
            TreeLivenessStatus::AliveMatch => "tree_alive",
            TreeLivenessStatus::IdentityMismatch | TreeLivenessStatus::Unconfirmed => {
                has_unconfirmed = true;
                "tree_liveness_unconfirmed"
            }
        };
        local.insert(tree.work_identity_ref, (tree.tree_id, reason));
    }

    let mut result = match supervisor._recovery.reconcile(request) {
        Ok(result) => result,
        Err(error)
            if error.code == ErrorCode::Unsupported
                && matches!(
                    error.details.get("reason"),
                    Some(JsonValue::String(r)) if r == "session_recovery_not_in_first_release"
                ) =>
        {
            RecoveryReconcileResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status: RecoveryReconcileStatus::Pending,
                items: Vec::new(),
                summary_notice_id: format!("recover:{project}:{}", request.recovery_id),
            }
        }
        Err(error) => return Err(error),
    };
    // Only the provider has delivery and replay evidence. Local liveness is
    // diagnostic, and cannot override its disposition or prove completion.
    let mut seen = std::collections::BTreeSet::new();
    result.items.retain(|item| {
        request.work_ids.contains(&item.work_identity_ref)
            && seen.insert(item.work_identity_ref.clone())
    });
    for work in &request.work_ids {
        if !seen.insert(work.clone()) {
            continue;
        }
        has_unconfirmed = true;
        let (state, reason) = local
            .remove(work)
            .unwrap_or_else(|| (String::new(), "recovery_evidence_missing"));
        result.items.push(RecoveryItem {
            work_identity_ref: work.clone(),
            disposition: None,
            lifecycle_state_ref: state,
            reason_code: reason.into(),
            checkpoint_ref: None,
            attempt_ref: None,
            effect_evidence: EffectEvidence::Unknown,
            idempotency_evidence_ref: None,
            safe_retry_after: None,
            human_action_key: None,
        });
    }
    if has_unconfirmed && result.status == RecoveryReconcileStatus::Complete {
        result.status = RecoveryReconcileStatus::Pending;
    }
    Ok(result)
}

pub(super) struct FlushCheckpoint<'a> {
    store: &'a dyn wefton_state_ports::store::StorePort,
    id: String,
    version: u64,
    entries: Vec<JsonValue>,
    pub(super) done: bool,
}
impl FlushCheckpoint<'_> {
    pub(super) fn record(self) -> Result<()> {
        self.store
            .update(EVENTS_COLLECTION, &self.id, Some(self.version), &mut |r| {
                r.fields
                    .insert("flushed".into(), JsonValue::Array(self.entries.clone()));
                Ok(None)
            })?;
        Ok(())
    }
}

pub(super) fn flush_checkpoint<'a>(
    state: &'a dyn StatePorts,
    event: &LifecycleEvent,
    trees: &[(ProcessTreeIdentity, u64)],
) -> Result<FlushCheckpoint<'a>> {
    let store = state.project_store(project_of(&event.scope)?)?;
    let id = format!("seen:{}", event.event_id);
    let row = store.get(EVENTS_COLLECTION, &id)?.ok_or_else(|| {
        refusal(
            ErrorCode::IntegrityFailure,
            "pending event missing",
            "找不到待執行事件",
            "lifecycle_event_state_corrupt",
        )
    })?;
    let entries: Vec<_> = trees
        .iter()
        .map(|(t, v)| {
            JsonValue::Array(vec![
                JsonValue::String(t.tree_id.clone()),
                JsonValue::String(t.lifecycle_claim_ref.clone()),
                JsonValue::String(t.work_identity_ref.clone()),
                JsonValue::String(t.root_start_identity.clone()),
                JsonValue::Number(JsonNumber::Unsigned(*v)),
            ])
        })
        .collect();
    let done = matches!(row.fields.get("flushed"),Some(JsonValue::Array(old)) if entries.iter().all(|entry|old.contains(entry)));
    Ok(FlushCheckpoint {
        store,
        id,
        version: row.version,
        entries,
        done,
    })
}

fn recovery_recorded(
    state: &dyn StatePorts,
    request: &RecoveryReconcileRequest,
    result: &RecoveryReconcileResult,
) -> Result<bool> {
    use wefton_contracts::platform_recovery_records::RecoveryDisposition;
    if result.status == RecoveryReconcileStatus::Pending
        || result.scope != request.scope
        || result.request_id != request.request_id
        || result.items.len() != request.work_ids.len()
    {
        return Ok(false);
    }
    let store = state.project_store(project_of(&request.scope)?)?;
    let mut held = false;
    for item in &result.items {
        if matches!(
            item.disposition,
            Some(RecoveryDisposition::Resumed | RecoveryDisposition::Restarted)
        ) {
            continue;
        }
        let id = format!("hold:{}:{}", request.owner_epoch, item.work_identity_ref);
        let Some(row) = store.get("recovery-holds", &id)? else {
            return Ok(false);
        };
        if row.fields.get("reason") != Some(&JsonValue::String(item.reason_code.clone()))
            || row.fields.get("lastRecoveryId")
                != Some(&JsonValue::String(request.recovery_id.clone()))
        {
            return Ok(false);
        }
        held = true;
    }
    Ok(if held {
        result.status == RecoveryReconcileStatus::Blocked
    } else {
        result.status == RecoveryReconcileStatus::Complete
    })
}

fn complete(state: &dyn StatePorts, event: &LifecycleEvent) -> Result<()> {
    let store = state.project_store(project_of(&event.scope)?)?;
    let id = format!("seen:{}", event.event_id);
    let row = store.get(EVENTS_COLLECTION, &id)?.ok_or_else(|| {
        refusal(
            ErrorCode::IntegrityFailure,
            "pending event missing",
            "找不到待執行事件",
            "lifecycle_event_state_corrupt",
        )
    })?;
    store.update(EVENTS_COLLECTION, &id, Some(row.version), &mut |r| {
        r.fields.remove("flushed");
        r.fields.insert("completed".into(), JsonValue::Bool(true));
        Ok(None)
    })?;
    Ok(())
}

pub(super) fn run_supervisor(
    supervisor: &Supervisor,
    data_dir: &Path,
    events: &dyn OsEventSource,
    owner: &ProcessTreeIdentity,
) -> Result<()> {
    if data_dir.as_os_str().is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "supervisor data_dir is required",
            "監管程序需要 data_dir",
            "lifecycle_supervisor_invalid_input",
        ));
    }
    registry::validate_tree(owner)?;
    // Retry may re-enter with the original tree still registered. Verify the
    // exact local claim before reusing it. Ordinary registrations stay exclusive.
    if supervisor
        .list_registered_trees(&owner.scope)?
        .iter()
        .any(|t| t.tree_id == owner.tree_id && registry::same_registered_owner(t, owner))
    {
        claim::verify_held_for_tree(&supervisor._claim, supervisor._state.as_ref(), owner)?;
    } else {
        supervisor.register_tree(owner)?;
    }
    let clock = relaunch_ledger::ledger_clock(&supervisor._ledger);
    let run_deadline = PlatformDeadline {
        operation_id: format!("supervisor-run:{}", owner.tree_id),
        phase: "supervise".into(),
        remaining_ms: super::idle_quiesce_delay_ms(),
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    };
    let mut loop_error: Option<WeftonError> = None;
    let mut handler = |mut event: LifecycleEvent| {
        if loop_error.is_some() {
            return;
        }
        match dispatch(supervisor._state.as_ref(), &mut event, true) {
            Ok(res) if res.status == LifecycleEventStatus::Accepted => match res.next_phase {
                LifecycleNextPhase::Quiesce => {
                    if let Err(err) = quiesce_mod::execute(supervisor, &event, None, true) {
                        loop_error = Some(err);
                    }
                }
                LifecycleNextPhase::Flush => {
                    if let Err(err) = quiesce_mod::execute(supervisor, &event, None, true) {
                        loop_error = Some(err);
                        return;
                    }
                    let attempt = RelaunchAttemptRecord {
                        interface_revision: interface_revision(),
                        schema_version: schema_version(),
                        request_id: format!("relaunch:{}", event.event_id),
                        scope: owner.scope.clone(),
                        reason_code: "app_failure_relaunch".into(),
                        attempt_id: format!("relaunch:{}:{}", owner.tree_id, event.event_id),
                        started_at_utc: clock.now(),
                        boot_identity: owner.boot_identity.clone(),
                        owner_epoch: owner.owner_epoch,
                        admission_status: RelaunchAdmissionStatus::Unconfirmed,
                        ledger_revision: 0,
                    };
                    let owner_claim = match claim::verify_held_for_tree(
                        &supervisor._claim,
                        supervisor._state.as_ref(),
                        owner,
                    ) {
                        Ok(c) => c,
                        Err(err) => {
                            loop_error = Some(err);
                            return;
                        }
                    };
                    if let Err(err) = admit_relaunch_with_policy(
                        supervisor,
                        &default_relaunch_policy(),
                        &attempt,
                        &owner_claim,
                    ) {
                        loop_error = Some(err);
                    }
                }
                LifecycleNextPhase::Reconcile => {
                    let req = RecoveryReconcileRequest {
                        interface_revision: interface_revision(),
                        schema_version: schema_version(),
                        request_id: format!("reconcile:{}", event.event_id),
                        scope: owner.scope.clone(),
                        reason_code: event.reason_code.clone(),
                        recovery_id: format!("rec:{}", event.event_id),
                        event_id: event.event_id.clone(),
                        owner_epoch: owner.owner_epoch,
                        work_ids: vec![owner.work_identity_ref.clone()],
                        checkpoint_revision: 0,
                        stop_intent_revision: event.stop_intent_revision,
                        deadline: PlatformDeadline {
                            operation_id: format!("reconcile:{}", event.event_id),
                            phase: "reconcile".into(),
                            remaining_ms: super::shutdown_ceiling_ms(),
                            absolute_not_after_utc: None,
                            clock_evidence: event.clock_evidence.clone(),
                        },
                        cancel_ref: format!("reconcile:{}", event.event_id),
                    };
                    match recover(supervisor, &req).and_then(|result| {
                        recovery_recorded(supervisor._state.as_ref(), &req, &result)
                    }) {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(err) => loop_error = Some(err),
                    }
                }
                LifecycleNextPhase::None => {}
            },
            Ok(_) => return,
            Err(err) => {
                loop_error = Some(err);
            }
        }
        if loop_error.is_none()
            && let Err(err) = complete(supervisor._state.as_ref(), &event)
        {
            loop_error = Some(err);
        }
    };
    let source_res = events.run(&owner.scope, &run_deadline, &mut handler);

    if let Some(err) = loop_error {
        return Err(err);
    }
    source_res?;
    supervisor.deregister_tree(owner)?;
    Ok(())
}
