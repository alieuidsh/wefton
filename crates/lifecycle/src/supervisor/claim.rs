use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    LifecycleClaim, LifecycleClaimResult, LifecycleClaimStatus, ProcessTreeIdentity,
    TreeLivenessStatus, WorkIdentity,
};
use wefton_feature_ports::lifecycle::{LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, InsertRecord, LockOptions, StatePorts};

type Result<T> = std::result::Result<T, WeftonError>;

const COLLECTION: &str = "lifecycle-claims";
const RECORD_PREFIX: &str = "epoch:";

pub(super) type HeldSlot = Mutex<BTreeMap<String, Held>>;

pub(super) struct Held {
    pub(super) claim: LifecycleClaim,
    lock: Option<Box<dyn AdvisoryLock + Send>>,
    lock_path: PathBuf,
    release_failed: bool,
}

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn invalid() -> WeftonError {
    refusal(
        ErrorCode::InvalidInput,
        "invalid lifecycle claim request",
        "無效的生命週期宣告請求",
        "lifecycle_claim_invalid",
    )
}

fn stable_hex_hash(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn slot_key(project: &str, resource: &str) -> String {
    format!("{project}\x1f{resource}")
}

fn epoch_record_id(resource: &str) -> String {
    format!("{RECORD_PREFIX}{resource}")
}

fn lock_path_for(project: &str, resource: &str) -> PathBuf {
    let digest = stable_hex_hash(&slot_key(project, resource));
    PathBuf::from(format!("lifecycle-claim-{digest}.lock"))
}

#[allow(clippy::too_many_arguments)]
fn validate(
    revision: &str,
    schema: u32,
    request_id: &str,
    scope: &PlatformScope,
    reason: &str,
    operation: &str,
    requester: &str,
    deadline: &PlatformDeadline,
    data_dir: &str,
    owner: &str,
    owner_epoch: u64,
    resource: &str,
    ledger: &crate::relaunch_ledger::RelaunchLedger,
) -> Result<()> {
    if revision != "S15-IF-2"
        || schema != 1
        || owner_epoch == 0
        || [
            request_id,
            reason,
            operation,
            requester,
            data_dir,
            owner,
            resource,
            &scope.os,
            &scope.user_identity,
            &scope.data_dir_identity,
            &deadline.phase,
        ]
        .iter()
        .any(|s| s.is_empty())
        || scope.project_id.as_deref() == Some("")
        || scope.data_dir_identity != data_dir
        || requester != owner
        || deadline.operation_id != operation
        || deadline.remaining_ms == 0
        || deadline.remaining_ms == u64::MAX
    {
        return Err(invalid());
    }
    if matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && deadline
        .absolute_not_after_utc
        .is_some_and(|end| end <= crate::relaunch_ledger::ledger_clock(ledger).now())
    {
        return Err(invalid());
    }
    Ok(())
}

fn result(
    revision: &str,
    schema: u32,
    id: &str,
    scope: &PlatformScope,
    reason: &str,
    status: LifecycleClaimStatus,
    claim: Option<LifecycleClaim>,
) -> LifecycleClaimResult {
    LifecycleClaimResult {
        interface_revision: revision.into(),
        schema_version: schema,
        request_id: id.into(),
        scope: scope.clone(),
        reason_code: reason.into(),
        status,
        claim,
    }
}

fn read_stored_epoch(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    resource: &str,
) -> Result<Option<u64>> {
    let project = scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(invalid)?;
    if resource.is_empty() {
        return Err(invalid());
    }
    let store = state.project_store(project)?;
    let row = store.get(COLLECTION, &epoch_record_id(resource))?;
    match row {
        None => Ok(None),
        Some(record) => match record.fields.get("epoch") {
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Ok(Some(*value)),
            _ => Err(refusal(
                ErrorCode::IntegrityFailure,
                "corrupt lifecycle claim epoch record",
                "損毀的生命週期宣告紀元記錄",
                "lifecycle_claim_corrupt",
            )),
        },
    }
}

pub(super) fn current_epoch(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    resource: &str,
) -> Result<u64> {
    Ok(read_stored_epoch(state, scope, resource)?.unwrap_or(0))
}

fn verify_durable_fencing(state: &dyn StatePorts, claim: &LifecycleClaim) -> Result<()> {
    let stored = read_stored_epoch(state, &claim.scope, &claim.resource_identity)?;
    if stored != Some(claim.fencing_revision) {
        return Err(refusal(
            ErrorCode::Conflict,
            "held lifecycle claim fencing revision is stale or missing",
            "持有的生命週期宣告柵欄版本已過期或遺失",
            "lifecycle_claim_stale",
        ));
    }
    Ok(())
}

pub(super) fn with_verified_held_for_tree<T>(
    held: &HeldSlot,
    state: &dyn StatePorts,
    tree: &ProcessTreeIdentity,
    commit: impl FnOnce(&LifecycleClaim) -> Result<T>,
) -> Result<T> {
    let slots = held.lock().map_err(|_| {
        refusal(
            ErrorCode::IntegrityFailure,
            "lifecycle claim state is poisoned",
            "生命週期宣告狀態已損毀",
            "lifecycle_claim_state_poisoned",
        )
    })?;
    let Some(entry) = slots.values().find(|entry| {
        !entry.release_failed
            && entry.lock.is_some()
            && entry.claim.claim_ref == tree.lifecycle_claim_ref
            && entry.claim.scope == tree.scope
            && entry.claim.owner_epoch == tree.owner_epoch
    }) else {
        return Err(refusal(
            ErrorCode::Forbidden,
            "tree registration requires a matching held lifecycle claim",
            "樹註冊需要相符的持有生命週期宣告",
            "lifecycle_claim_not_held",
        ));
    };
    let claim = entry.claim.clone();
    verify_durable_fencing(state, &claim)?;
    commit(&claim)
}

pub(super) fn verify_held_for_tree(
    held: &HeldSlot,
    state: &dyn StatePorts,
    tree: &ProcessTreeIdentity,
) -> Result<LifecycleClaim> {
    with_verified_held_for_tree(held, state, tree, |claim| Ok(claim.clone()))
}

pub(super) fn with_verified_held_claim<T>(
    held: &HeldSlot,
    state: &dyn StatePorts,
    claim: &LifecycleClaim,
    commit: impl FnOnce(&LifecycleClaim) -> Result<T>,
) -> Result<T> {
    let slots = held.lock().map_err(|_| {
        refusal(
            ErrorCode::IntegrityFailure,
            "lifecycle claim state is poisoned",
            "生命週期宣告狀態已損毀",
            "lifecycle_claim_state_poisoned",
        )
    })?;
    let Some(entry) = slots.values().find(|entry| {
        !entry.release_failed
            && entry.lock.is_some()
            && entry.claim.claim_ref == claim.claim_ref
            && entry.claim.resource_identity == claim.resource_identity
            && entry.claim.scope == claim.scope
            && entry.claim.owner_epoch == claim.owner_epoch
            && entry.claim.fencing_revision == claim.fencing_revision
    }) else {
        return Err(refusal(
            ErrorCode::Forbidden,
            "relaunch admission requires a matching held lifecycle claim",
            "重啟核准需要相符的持有生命週期宣告",
            "lifecycle_claim_not_held",
        ));
    };
    let verified = entry.claim.clone();
    verify_durable_fencing(state, &verified)?;
    commit(&verified)
}

pub(super) fn verify_held_claim(
    held: &HeldSlot,
    state: &dyn StatePorts,
    claim: &LifecycleClaim,
) -> Result<LifecycleClaim> {
    with_verified_held_claim(held, state, claim, |verified| Ok(verified.clone()))
}

pub(super) fn with_verified_held_for_scope<T>(
    held: &HeldSlot,
    state: &dyn StatePorts,
    scope: &PlatformScope,
    owner_epoch: u64,
    commit: impl FnOnce(&LifecycleClaim) -> Result<T>,
) -> Result<T> {
    let slots = held.lock().map_err(|_| {
        refusal(
            ErrorCode::IntegrityFailure,
            "lifecycle claim state is poisoned",
            "生命週期宣告狀態已損毀",
            "lifecycle_claim_state_poisoned",
        )
    })?;
    let Some(entry) = slots.values().find(|entry| {
        !entry.release_failed
            && entry.lock.is_some()
            && entry.claim.scope == *scope
            && entry.claim.owner_epoch == owner_epoch
    }) else {
        return Err(refusal(
            ErrorCode::Forbidden,
            "lifecycle operation requires a matching held claim",
            "生命週期作業需要相符的持有宣告",
            "lifecycle_claim_not_held",
        ));
    };
    let claim = entry.claim.clone();
    verify_durable_fencing(state, &claim)?;
    commit(&claim)
}

pub(super) fn verify_held_for_scope(
    held: &HeldSlot,
    state: &dyn StatePorts,
    scope: &PlatformScope,
    owner_epoch: u64,
) -> Result<LifecycleClaim> {
    with_verified_held_for_scope(held, state, scope, owner_epoch, |claim| Ok(claim.clone()))
}

impl super::Supervisor {
    /// Record the host process identity with the epoch CAS. This metadata is
    /// diagnostic only. Authority still comes from the lock and the epoch.
    pub fn acquire_host_claim(
        &self,
        request: &LifecycleClaimAcquireRequest,
        pid: u32,
        start: &str,
    ) -> Result<LifecycleClaimResult> {
        if pid == 0 || start.is_empty() {
            return Err(invalid());
        }
        acquire_inner(
            request,
            &self._ledger,
            self._state.as_ref(),
            &self._claim,
            Some((pid, start)),
            // Host services are not sessions; leaving a claim busy is the safe choice.
            &|_| Ok(false),
        )
    }
}

pub(super) fn acquire(
    request: &LifecycleClaimAcquireRequest,
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    state: &dyn StatePorts,
    held: &HeldSlot,
    prune_dead: &dyn Fn(&ProcessTreeIdentity) -> Result<bool>,
) -> Result<LifecycleClaimResult> {
    acquire_inner(request, ledger, state, held, None, prune_dead)
}

fn acquire_inner(
    request: &LifecycleClaimAcquireRequest,
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    state: &dyn StatePorts,
    held: &HeldSlot,
    holder: Option<(u32, &str)>,
    prune_dead: &dyn Fn(&ProcessTreeIdentity) -> Result<bool>,
) -> Result<LifecycleClaimResult> {
    validate(
        &request.interface_revision,
        request.schema_version,
        &request.request_id,
        &request.scope,
        &request.reason_code,
        &request.operation_id,
        &request.requester_identity,
        &request.deadline,
        &request.data_dir_identity,
        &request.owner_identity,
        request.owner_epoch,
        &request.resource_identity,
        ledger,
    )?;
    let reply = |status, claim| {
        result(
            &request.interface_revision,
            request.schema_version,
            &request.request_id,
            &request.scope,
            &request.reason_code,
            status,
            claim,
        )
    };
    let project = request
        .scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(invalid)?;
    let key = slot_key(project, &request.resource_identity);
    let slots = match held.try_lock() {
        Ok(slots) => slots,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Ok(reply(LifecycleClaimStatus::Busy, None));
        }
        Err(std::sync::TryLockError::Poisoned(_)) => {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "lifecycle claim state is poisoned",
                "生命週期宣告狀態已損毀",
                "lifecycle_claim_state_poisoned",
            ));
        }
    };
    if slots.contains_key(&key) {
        return Ok(reply(LifecycleClaimStatus::Busy, None));
    }
    drop(slots);
    let elapsed = crate::relaunch_ledger::ledger_clock(ledger).elapsed_origin();
    let store = state.project_store(project)?;
    let used = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut timeout = request
        .deadline
        .remaining_ms
        .saturating_sub(used)
        .min(2_000);
    if matches!(
        request.deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(end) = request.deadline.absolute_not_after_utc
    {
        let now = crate::relaunch_ledger::ledger_clock(ledger).now();
        timeout = timeout.min(
            u64::try_from(end.duration_since(now).map_err(|_| invalid())?.as_millis())
                .unwrap_or(u64::MAX),
        );
    }
    if timeout == 0 {
        return Err(invalid());
    }
    // A killed session never deregisters its tree. A tree of this resource
    // whose processes a fresh probe confirms are all gone is pruned first
    // (the tree registry lock is taken before, never inside, the resource
    // lock); a live or unconfirmed tree stays and keeps the claim busy below.
    if request.resource_identity.starts_with("session:") {
        let prefix = format!("i04-{}-", stable_hex_hash(&request.resource_identity));
        for tree in super::registry::list_registered_trees(state, &request.scope)?
            .iter()
            .filter(|tree| tree.lifecycle_claim_ref.starts_with(&prefix))
        {
            let _ = prune_dead(tree);
        }
    }
    let options = LockOptions {
        timeout: std::time::Duration::from_millis(timeout),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock_path = lock_path_for(project, &request.resource_identity);
    let lock = match state.store().acquire_file_lock(&lock_path, &options) {
        Ok(lock) => lock,
        Err(err)
            if matches!(
                err.details.get("reason"),
                Some(JsonValue::String(r)) if r == "lock_timeout" || r == "lock_reentrant"
            ) =>
        {
            return Ok(reply(LifecycleClaimStatus::Busy, None));
        }
        Err(err) => return Err(err),
    };
    // Recheck after the OS wait. Another task may have claimed this
    // resource or left a failed release to be retried in the meantime.
    let mut slots = match held.try_lock() {
        Ok(slots) => slots,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Ok(reply(LifecycleClaimStatus::Busy, None));
        }
        Err(std::sync::TryLockError::Poisoned(_)) => {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "lifecycle claim state is poisoned",
                "生命週期宣告狀態已損毀",
                "lifecycle_claim_state_poisoned",
            ));
        }
    };
    if slots.contains_key(&key) {
        return Ok(reply(LifecycleClaimStatus::Busy, None));
    }
    let record_id = epoch_record_id(&request.resource_identity);
    let row = store.get(COLLECTION, &record_id)?;
    let previous = match &row {
        None => 0,
        Some(record) => match record.fields.get("epoch") {
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
            _ => return Err(invalid()),
        },
    };
    if previous != request.expected_fencing_revision {
        let _ = lock.release();
        return Ok(reply(LifecycleClaimStatus::Stale, None));
    }
    // A host lock disappears at process exit. Its runtime can outlive it.
    // With the resource lock held no new owner can publish a session tree.
    if request.resource_identity.starts_with("session:") && previous > 0 {
        let prefix = format!("i04-{}-", stable_hex_hash(&request.resource_identity));
        if super::registry::list_registered_trees(state, &request.scope)?
            .iter()
            .any(|tree| tree.lifecycle_claim_ref.starts_with(&prefix))
        {
            lock.release()?;
            return Ok(reply(LifecycleClaimStatus::Busy, None));
        }
    }
    let next = previous.checked_add(1).ok_or_else(invalid)?;
    let mut fields: BTreeMap<String, JsonValue> = [(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(next)),
    )]
    .into();
    if let Some((pid, start)) = holder {
        let clock = crate::relaunch_ledger::ledger_clock(ledger);
        let acquired = clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| invalid())?;
        fields.extend([
            (
                "pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(pid.into())),
            ),
            ("startIdentity".into(), JsonValue::String(start.into())),
            (
                "bootIdentity".into(),
                JsonValue::String(clock.boot_identity()?),
            ),
            (
                "acquiredAt".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    acquired.as_millis().try_into().map_err(|_| invalid())?,
                )),
            ),
        ]);
    }
    if let Some(record) = row {
        store.update(COLLECTION, &record_id, Some(record.version), &mut |value| {
            value.fields = fields.clone();
            Ok(None)
        })?;
    } else {
        store.insert(
            COLLECTION,
            &InsertRecord {
                id: record_id,
                fields,
            },
        )?;
    }
    let claim = LifecycleClaim {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        data_dir_identity: request.data_dir_identity.clone(),
        owner_identity: request.owner_identity.clone(),
        owner_epoch: request.owner_epoch,
        fencing_revision: next,
        resource_identity: request.resource_identity.clone(),
        claim_ref: format!("i04-{}-{next}", stable_hex_hash(&request.resource_identity)),
    };
    slots.insert(
        key,
        Held {
            claim: claim.clone(),
            lock: Some(lock.into_claim()?),
            lock_path,
            release_failed: false,
        },
    );
    Ok(reply(LifecycleClaimStatus::Acquired, Some(claim)))
}

pub(super) fn release(
    request: &LifecycleClaimReleaseRequest,
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    state: &dyn StatePorts,
    held: &HeldSlot,
    has_live_trees: impl FnOnce(&str, &str) -> Result<bool>,
) -> Result<LifecycleClaimResult> {
    validate(
        &request.interface_revision,
        request.schema_version,
        &request.request_id,
        &request.scope,
        &request.reason_code,
        &request.operation_id,
        &request.requester_identity,
        &request.deadline,
        &request.data_dir_identity,
        &request.owner_identity,
        request.owner_epoch,
        &request.resource_identity,
        ledger,
    )?;
    if request.claim_ref.is_empty() {
        return Err(invalid());
    }
    let reply = |status| {
        result(
            &request.interface_revision,
            request.schema_version,
            &request.request_id,
            &request.scope,
            &request.reason_code,
            status,
            None,
        )
    };
    let project = request
        .scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(invalid)?;
    let key = slot_key(project, &request.resource_identity);
    let mut slots = match held.try_lock() {
        Ok(slots) => slots,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Ok(reply(LifecycleClaimStatus::Busy));
        }
        Err(std::sync::TryLockError::Poisoned(_)) => {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "lifecycle claim state is poisoned",
                "生命週期宣告狀態已損毀",
                "lifecycle_claim_state_poisoned",
            ));
        }
    };
    let matches = slots.get(&key).is_some_and(|h| {
        h.claim.scope == request.scope
            && h.claim.data_dir_identity == request.data_dir_identity
            && h.claim.owner_identity == request.owner_identity
            && h.claim.owner_epoch == request.owner_epoch
            && h.claim.fencing_revision == request.fencing_revision
            && h.claim.resource_identity == request.resource_identity
            && h.claim.claim_ref == request.claim_ref
    });
    if !matches {
        return Ok(reply(LifecycleClaimStatus::Stale));
    }
    if has_live_trees(project, &request.claim_ref)? {
        return Err(refusal(
            ErrorCode::Conflict,
            "cannot release lifecycle claim while registered trees remain active",
            "仍有已註冊的處理程序樹處於作用中，無法釋放生命週期宣告",
            "lifecycle_claim_has_live_trees",
        ));
    }
    if request.resource_identity.starts_with("host-service:")
        || request
            .resource_identity
            .starts_with("host-service-supervisor:")
    {
        let store = state.project_store(project)?;
        let id = epoch_record_id(&request.resource_identity);
        if let Some(row) = store.get(COLLECTION, &id)?
            && row.fields.contains_key("pid")
            && row.fields.get("epoch")
                == Some(&JsonValue::Number(JsonNumber::Unsigned(
                    request.fencing_revision,
                )))
        {
            store.update(COLLECTION, &id, Some(row.version), &mut |record| {
                record.fields.retain(|k, _| k == "epoch");
                Ok(None)
            })?;
        }
    }
    let entry = slots.get_mut(&key).expect("matched key present");
    if let Some(lock) = entry.lock.take() {
        if let Err(err) = lock.release() {
            entry.release_failed = true;
            return Err(err);
        }
        slots.remove(&key);
        return Ok(reply(LifecycleClaimStatus::Released));
    }
    if entry.release_failed {
        let options = LockOptions {
            timeout: std::time::Duration::from_millis(request.deadline.remaining_ms.min(2_000)),
            ..wefton_state_ports::store::default_lock_options()
        };
        let path = entry.lock_path.clone();
        drop(slots);
        let lock = state.store().acquire_file_lock(&path, &options)?;
        let mut slots = held.lock().map_err(|_| invalid())?;
        if !slots
            .get(&key)
            .is_some_and(|entry| entry.release_failed && entry.claim.claim_ref == request.claim_ref)
        {
            return Ok(reply(LifecycleClaimStatus::Stale));
        }
        lock.release()?;
        slots.remove(&key);
        return Ok(reply(LifecycleClaimStatus::Released));
    }
    Ok(reply(LifecycleClaimStatus::Stale))
}

fn session_lock_busy(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason))
        if matches!(reason.as_str(), "lock_timeout" | "lock_reentrant"))
}

impl super::Supervisor {
    /// The runtime may outlive its host. Take the exact session resource
    /// before probing it, and retain it until recovery has made its decision.
    /// Contention means the session is still owned and must be left alone.
    pub fn with_interrupted_session(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
        preview: bool,
        decide: impl FnOnce(
            Option<&ProcessTreeIdentity>,
            wefton_contracts::platform_tree_records::TreeLivenessStatus,
            wefton_contracts::platform_tree_records::TreeCloseStatus,
        ) -> Result<
            wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        >,
    ) -> Result<Option<wefton_contracts::platform_recovery_records::RecoveryReconcileResult>> {
        use wefton_contracts::platform_tree_records::{
            TreeCloseMode, TreeCloseRequest, TreeCloseStatus as Closed, TreeLivenessStatus as Live,
        };
        use wefton_feature_ports::lifecycle::LifecycleService;
        let project = &work.project_id;
        if work.scope.project_id.as_ref() != Some(project) || work.agent_id.is_empty() {
            return Err(invalid());
        }
        let resource = format!("session:{project}:{}", work.agent_id);
        let options = LockOptions {
            timeout: std::time::Duration::from_millis(20),
            ..wefton_state_ports::store::default_lock_options()
        };
        let lock = if preview {
            None
        } else {
            Some(
                match self
                    ._state
                    .store()
                    .acquire_file_lock(&lock_path_for(project, &resource), &options)
                {
                    Ok(lock) => lock.into_claim()?,
                    Err(err) if session_lock_busy(&err) => {
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                },
            )
        };
        let revision = self.current_claim_epoch(&work.scope, &resource)?;
        let claim_ref = format!("i04-{}-{revision}", stable_hex_hash(&resource));
        let work_ref = format!("work:{}/{}", work.run_id, work.attempt_id);
        let trees = self.list_registered_trees(&work.scope)?;
        let mut matching = trees
            .iter()
            .filter(|t| t.work_identity_ref == work_ref || t.lifecycle_claim_ref == claim_ref);
        let tree = matching.next();
        let mut live = Live::Unconfirmed;
        let mut closed = Closed::CleanupUnconfirmed;
        if let Some(tree) = tree
            && matching.next().is_none()
            && revision != 0
            && tree.lifecycle_claim_ref == claim_ref
            && tree.work_identity_ref == work_ref
            && tree.scope == work.scope
            && tree.owner_epoch == work.owner_epoch
            && tree.boot_identity
                == crate::relaunch_ledger::ledger_clock(&self._ledger).boot_identity()?
        {
            let request = TreeCloseRequest {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: work.request_id.clone(),
                scope: work.scope.clone(),
                reason_code: "recovery".into(),
                tree: tree.clone(),
                mode: TreeCloseMode::Cancel,
                reason: "recovery".into(),
                deadline: PlatformDeadline {
                    operation_id: work.attempt_id.clone(),
                    phase: "recover".into(),
                    remaining_ms: super::shutdown_ceiling_ms(),
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Verified,
                },
                cancel_ref: format!("recover:{}", work.attempt_id),
            };
            if preview {
                // Inspect the same native scope as close. A dead root alone
                // cannot stand in for a verified dead group.
                live = probe_session_tree(
                    self._process.as_ref(),
                    crate::relaunch_ledger::ledger_clock(&self._ledger).as_ref(),
                    work,
                    tree,
                );
                if live == Live::Dead {
                    closed = Closed::AlreadyGone;
                }
            } else {
                closed = self.close(&request)?.status;
                live = match closed {
                    Closed::VerifiedDead | Closed::AlreadyGone => Live::Dead,
                    Closed::Refused => Live::IdentityMismatch,
                    Closed::CleanupUnconfirmed => Live::Unconfirmed,
                };
            }
        }
        let decision = decide(tree, live, closed.clone())?;
        if !preview && let Some(tree) = tree
            && matches!(closed, Closed::VerifiedDead | Closed::AlreadyGone)
            // Retain the verified tree identity for a settlement retry.
            && !decision.items.iter().any(|i|i.reason_code=="recovery_settlement_retry")
        {
            // Releasing a hold must probe the original native handle again.
            // Preserve its identity before removing the active registration.
            if decision.status
                == wefton_contracts::platform_recovery_records::RecoveryReconcileStatus::Blocked
            {
                let store = self._state.project_store(project)?;
                let row = store
                    .get(super::registry::TREES_COLLECTION, &tree.tree_id)?
                    .ok_or_else(invalid)?;
                if super::registry::decode_tree(&row)? != *tree {
                    return Err(invalid());
                }
                if let Some(saved) = store.get(HELD_TREES, &work.attempt_id)? {
                    if saved.fields != row.fields {
                        return Err(invalid());
                    }
                } else {
                    store.insert(
                        HELD_TREES,
                        &InsertRecord {
                            id: work.attempt_id.clone(),
                            fields: row.fields,
                        },
                    )?;
                }
            }
            self.deregister_tree(tree)?;
        }
        if let Some(lock) = lock {
            lock.release()?;
        }
        Ok(Some(decision))
    }
}

const HELD_TREES: &str = "recovery-held-trees";

fn probe_session_tree(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    work: &WorkIdentity,
    tree: &ProcessTreeIdentity,
) -> TreeLivenessStatus {
    super::liveness::tree_liveness(
        process,
        clock,
        &wefton_contracts::platform_tree_records::TreeLivenessRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: work.request_id.clone(),
            scope: work.scope.clone(),
            reason_code: "recovery".into(),
            tree: tree.clone(),
            fresh: true,
            deadline: PlatformDeadline {
                operation_id: work.attempt_id.clone(),
                phase: "recover".into(),
                remaining_ms: super::shutdown_ceiling_ms(),
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
        },
    )
    .status
}

/// Keep both the session and the registry stable through the caller's
/// project transaction. Unlike recovery, a release must never close a tree.
pub struct SessionReleaseGuard<'a> {
    state: &'a dyn StatePorts,
    work: &'a WorkIdentity,
    _session: Box<dyn AdvisoryLock + Send>,
    _registry: Box<dyn AdvisoryLock>,
}

impl<'a> SessionReleaseGuard<'a> {
    /// Acquire before the project lock, in the same order as recovery.
    pub fn acquire(state: &'a dyn StatePorts, work: &'a WorkIdentity) -> Result<Option<Self>> {
        let project = &work.project_id;
        let resource = format!("session:{project}:{}", work.agent_id);
        let options = LockOptions {
            timeout: std::time::Duration::from_millis(20),
            ..wefton_state_ports::store::default_lock_options()
        };
        let session = match state
            .store()
            .acquire_file_lock(&lock_path_for(project, &resource), &options)
        {
            Ok(lock) => lock.into_claim()?,
            Err(e) if session_lock_busy(&e) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        // `None` = either lock is taken; the caller refuses as busy.
        let registry = match state
            .store()
            .acquire_file_lock(&super::registry::registry_lock_path(project), &options)
        {
            Ok(lock) => lock,
            Err(e) if session_lock_busy(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(Some(Self {
            state,
            work,
            _session: session,
            _registry: registry,
        }))
    }
    pub fn probe(
        &self,
        process: &dyn wefton_execution_ports::process::ProcessPort,
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        never_started: bool,
    ) -> Result<(
        TreeLivenessStatus,
        Option<wefton_state_ports::store::AuditedChange>,
    )> {
        use super::registry;
        use TreeLivenessStatus as Live;
        let state = self.state;
        let work = self.work;
        let project = &work.project_id;
        let resource = format!("session:{project}:{}", work.agent_id);
        let refuse = |status| Ok((status, None));
        let store = state.project_store(project)?;
        let revision = current_epoch(state, &work.scope, &resource)?;
        let claim_ref = format!("i04-{}-{revision}", stable_hex_hash(&resource));
        let work_ref = format!("work:{}/{}", work.run_id, work.attempt_id);
        let saved = store
            .get(HELD_TREES, &work.attempt_id)?
            .as_ref()
            .map(registry::decode_tree)
            .transpose()?;
        let mut registered = None;
        for row in store.list(registry::TREES_COLLECTION, &|_| true)? {
            let tree = registry::decode_tree(&row)?;
            if tree.work_identity_ref != work_ref && tree.lifecycle_claim_ref != claim_ref {
                continue;
            }
            if tree.scope != work.scope || tree.boot_identity != clock.boot_identity()? {
                return refuse(Live::IdentityMismatch);
            }
            if registered.is_some()
                || revision == 0
                || tree.lifecycle_claim_ref != claim_ref
                || tree.work_identity_ref != work_ref
                || tree.owner_epoch != work.owner_epoch
                || tree.tree_id != row.id
                || saved.as_ref().is_some_and(|s| s != &tree)
            {
                return refuse(Live::Unconfirmed);
            }
            registered = Some((tree, row.version));
        }
        let (tree, delete) = match (registered, saved) {
            (Some((tree, version)), _) => {
                let change = wefton_state_ports::store::AuditedChange::Delete {
                    collection: registry::TREES_COLLECTION.into(),
                    id: tree.tree_id.clone(),
                    version,
                };
                (tree, Some(change))
            }
            (None, Some(tree)) => (tree, None),
            (None, None) => {
                return Ok((
                    if never_started {
                        Live::Dead
                    } else {
                        Live::Unconfirmed
                    },
                    None,
                ));
            }
        };
        if tree.scope != work.scope || tree.boot_identity != clock.boot_identity()? {
            return refuse(Live::IdentityMismatch);
        }
        if tree.work_identity_ref != work_ref
            || tree.owner_epoch != work.owner_epoch
            || tree.lifecycle_claim_ref != claim_ref
            || revision == 0
        {
            return refuse(Live::Unconfirmed);
        }
        let live = match probe_session_tree(process, clock, work, &tree) {
            Live::IdentityMismatch => Live::Unconfirmed,
            status => status,
        };
        Ok((live, delete))
    }
}
