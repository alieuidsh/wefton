use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeLivenessRequest,
    TreeLivenessStatus, TreeRegistrationResult, TreeRegistrationStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, LockOptions, StatePorts, StoredRecord};

use super::{claim, liveness};

type Result<T> = std::result::Result<T, WeftonError>;

pub(super) const TREES_COLLECTION: &str = "lifecycle-trees";

pub(super) type LocalClaimTrees = Mutex<BTreeMap<String, BTreeSet<String>>>;

pub(super) fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(super) fn stable_hex_hash(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub(super) fn registry_lock_path(project: &str) -> PathBuf {
    PathBuf::from(format!("lifecycle-trees-{}.lock", stable_hex_hash(project)))
}

pub(super) fn project_of(scope: &PlatformScope) -> Result<&str> {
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

fn is_supervised(tree: &ProcessTreeIdentity) -> bool {
    matches!(
        tree.assignment_status,
        AssignmentStatus::Verified | AssignmentStatus::ProcessGroup
    ) || (tree.supervision_mechanism == SupervisionMechanism::ProcessGroup
        && tree.assignment_status == AssignmentStatus::NotApplicable)
}

pub(super) fn validate_tree(tree: &ProcessTreeIdentity) -> Result<&str> {
    let project = project_of(&tree.scope)?;
    if tree.interface_revision.is_empty()
        || tree.schema_version == 0
        || tree.request_id.is_empty()
        || tree.reason_code.is_empty()
        || tree.tree_id.is_empty()
        || tree.work_identity_ref.is_empty()
        || tree.owner_epoch == 0
        || tree.boot_identity.is_empty()
        || tree.root_pid == 0
        || tree.root_start_identity.is_empty()
        || tree.supervision_ref.is_empty()
        || tree.mechanism_evidence_ref.is_empty()
        || tree.lifecycle_claim_ref.is_empty()
        || tree.scope.os.is_empty()
        || tree.scope.user_identity.is_empty()
        || tree.scope.data_dir_identity.is_empty()
        || !is_supervised(tree)
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid or unverified process tree identity",
            "無效或未驗證的處理程序樹識別",
            "lifecycle_tree_identity_invalid",
        ));
    }
    Ok(project)
}

fn mechanism_to_str(value: &SupervisionMechanism) -> &'static str {
    match value {
        SupervisionMechanism::Job => "job",
        SupervisionMechanism::Watchdog => "watchdog",
        SupervisionMechanism::JobAndWatchdog => "job_and_watchdog",
        SupervisionMechanism::ProcessGroup => "process_group",
        SupervisionMechanism::PlatformNative => "platform_native",
    }
}

fn mechanism_from_str(value: &str) -> Option<SupervisionMechanism> {
    match value {
        "job" => Some(SupervisionMechanism::Job),
        "watchdog" => Some(SupervisionMechanism::Watchdog),
        "job_and_watchdog" => Some(SupervisionMechanism::JobAndWatchdog),
        "process_group" => Some(SupervisionMechanism::ProcessGroup),
        "platform_native" => Some(SupervisionMechanism::PlatformNative),
        _ => None,
    }
}

fn assignment_from_str(value: &str) -> Option<AssignmentStatus> {
    match value {
        "verified" => Some(AssignmentStatus::Verified),
        "notapplicable" => Some(AssignmentStatus::NotApplicable),
        "unverified" => Some(AssignmentStatus::Unverified),
        "failed" => Some(AssignmentStatus::Failed),
        "process_group" => Some(AssignmentStatus::ProcessGroup),
        _ => None,
    }
}

fn time_to_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn ms_to_time(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn encode_tree(tree: &ProcessTreeIdentity) -> BTreeMap<String, JsonValue> {
    let text = |s: &str| JsonValue::String(s.into());
    let num = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
    BTreeMap::from([
        ("interface_revision".into(), text(&tree.interface_revision)),
        ("schema_version".into(), num(u64::from(tree.schema_version))),
        ("request_id".into(), text(&tree.request_id)),
        ("scope_os".into(), text(&tree.scope.os)),
        (
            "scope_user_identity".into(),
            text(&tree.scope.user_identity),
        ),
        (
            "scope_data_dir_identity".into(),
            text(&tree.scope.data_dir_identity),
        ),
        (
            "scope_project_id".into(),
            tree.scope
                .project_id
                .as_deref()
                .map_or(JsonValue::Null, text),
        ),
        ("reason_code".into(), text(&tree.reason_code)),
        ("tree_id".into(), text(&tree.tree_id)),
        ("work_identity_ref".into(), text(&tree.work_identity_ref)),
        ("owner_epoch".into(), num(tree.owner_epoch)),
        ("boot_identity".into(), text(&tree.boot_identity)),
        ("root_pid".into(), num(u64::from(tree.root_pid))),
        (
            "root_start_identity".into(),
            text(&tree.root_start_identity),
        ),
        ("supervision_ref".into(), text(&tree.supervision_ref)),
        (
            "supervision_mechanism".into(),
            text(mechanism_to_str(&tree.supervision_mechanism)),
        ),
        (
            "assignment_status".into(),
            text(tree.assignment_status.as_str()),
        ),
        (
            "mechanism_evidence_ref".into(),
            text(&tree.mechanism_evidence_ref),
        ),
        (
            "lifecycle_claim_ref".into(),
            text(&tree.lifecycle_claim_ref),
        ),
        (
            "backend_invocation_id".into(),
            text(&tree.backend_invocation_id),
        ),
        ("launch_version_ref".into(), text(&tree.launch_version_ref)),
        ("created_at_ms".into(), num(time_to_ms(tree.created_at))),
        (
            "last_verified_at_ms".into(),
            num(time_to_ms(tree.last_verified_at)),
        ),
    ])
}

pub(super) fn decode_tree(record: &StoredRecord) -> Result<ProcessTreeIdentity> {
    let corrupt = || {
        refusal(
            ErrorCode::IntegrityFailure,
            "corrupt lifecycle tree registry record",
            "損毀的生命週期樹註冊記錄",
            "lifecycle_tree_record_corrupt",
        )
    };
    let str_field = |key: &str| match record.fields.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(corrupt()),
    };
    let u64_field = |key: &str| match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => Ok(*v as u64),
        _ => Err(corrupt()),
    };
    let project_id = match record.fields.get("scope_project_id") {
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(JsonValue::Null) | None => None,
        _ => return Err(corrupt()),
    };
    let schema_version = u32::try_from(u64_field("schema_version")?).map_err(|_| corrupt())?;
    let root_pid = u32::try_from(u64_field("root_pid")?).map_err(|_| corrupt())?;
    let supervision_mechanism =
        mechanism_from_str(&str_field("supervision_mechanism")?).ok_or_else(corrupt)?;
    let assignment_status =
        assignment_from_str(&str_field("assignment_status")?).ok_or_else(corrupt)?;
    Ok(ProcessTreeIdentity {
        interface_revision: str_field("interface_revision")?,
        schema_version,
        request_id: str_field("request_id")?,
        scope: PlatformScope {
            os: str_field("scope_os")?,
            user_identity: str_field("scope_user_identity")?,
            data_dir_identity: str_field("scope_data_dir_identity")?,
            project_id,
        },
        reason_code: str_field("reason_code")?,
        tree_id: str_field("tree_id")?,
        work_identity_ref: str_field("work_identity_ref")?,
        owner_epoch: u64_field("owner_epoch")?,
        boot_identity: str_field("boot_identity")?,
        root_pid,
        root_start_identity: str_field("root_start_identity")?,
        supervision_ref: str_field("supervision_ref")?,
        supervision_mechanism,
        assignment_status,
        mechanism_evidence_ref: str_field("mechanism_evidence_ref")?,
        lifecycle_claim_ref: str_field("lifecycle_claim_ref")?,
        backend_invocation_id: str_field("backend_invocation_id")?,
        launch_version_ref: str_field("launch_version_ref")?,
        created_at: ms_to_time(u64_field("created_at_ms")?),
        last_verified_at: ms_to_time(u64_field("last_verified_at_ms")?),
    })
}

fn track_local(local: &LocalClaimTrees, claim_ref: &str, tree_id: &str) {
    if let Ok(mut map) = local.lock() {
        map.entry(claim_ref.into())
            .or_default()
            .insert(tree_id.into());
    }
}

pub(super) fn untrack_local(local: &LocalClaimTrees, claim_ref: &str, tree_id: &str) {
    if let Ok(mut map) = local.lock()
        && let Some(set) = map.get_mut(claim_ref)
    {
        set.remove(tree_id);
        if set.is_empty() {
            map.remove(claim_ref);
        }
    }
}

pub(super) fn claim_has_live_trees(
    state: &dyn StatePorts,
    local: &LocalClaimTrees,
    project: &str,
    claim_ref: &str,
) -> Result<bool> {
    let store = state.project_store(project)?;
    let rows = store.list(TREES_COLLECTION, &|_| true)?;
    let mut found_live = false;
    for row in rows {
        let decoded = decode_tree(&row)?;
        if decoded.lifecycle_claim_ref == claim_ref {
            found_live = true;
            break;
        }
    }
    if !found_live && let Ok(mut map) = local.lock() {
        map.remove(claim_ref);
    }
    Ok(found_live)
}

pub(super) fn same_registered_owner(a: &ProcessTreeIdentity, b: &ProcessTreeIdentity) -> bool {
    a.lifecycle_claim_ref == b.lifecycle_claim_ref
        && a.owner_epoch == b.owner_epoch
        && a.scope == b.scope
        && a.root_pid == b.root_pid
        && a.root_start_identity == b.root_start_identity
        && a.work_identity_ref == b.work_identity_ref
        && a.boot_identity == b.boot_identity
        && a.supervision_ref == b.supervision_ref
}

pub(super) fn register_tree(
    state: &dyn StatePorts,
    process: &dyn ProcessPort,
    clock: &dyn ClockPort,
    held: &claim::HeldSlot,
    local: &LocalClaimTrees,
    tree: &ProcessTreeIdentity,
) -> Result<TreeRegistrationResult> {
    let project = validate_tree(tree)?;
    let prechecked_claim = claim::verify_held_for_tree(held, state, tree)?;
    let options = LockOptions {
        timeout: Duration::from_millis(2_000),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock = state
        .store()
        .acquire_file_lock(&registry_lock_path(project), &options)?;
    let outcome = (|| -> Result<TreeRegistrationResult> {
        let store = state.project_store(project)?;
        // A session admitted before stop may still be installing its tree.
        // The final quiesce check takes this same registry lock.
        if prechecked_claim.resource_identity.starts_with("session:")
            && super::quiesce::read_stop_intent(state, &tree.scope)?.active
        {
            return Err(refusal(
                ErrorCode::Conflict,
                "session launch blocked by stop intent",
                "停止意圖已阻止工作階段啟動",
                "lifecycle_stop_intent_active",
            ));
        }
        let encoded = encode_tree(tree);
        if let Some(existing_row) = store.get(TREES_COLLECTION, &tree.tree_id)? {
            let existing = decode_tree(&existing_row)?;
            if tree.owner_epoch < existing.owner_epoch {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "stale owner epoch cannot replace registered process tree",
                    "過期的擁有者紀元無法取代已註冊的處理程序樹",
                    "lifecycle_tree_stale_epoch",
                ));
            }
            let live = liveness::probe_tree_liveness(
                process,
                clock,
                &TreeLivenessRequest {
                    interface_revision: tree.interface_revision.clone(),
                    schema_version: tree.schema_version,
                    request_id: tree.request_id.clone(),
                    scope: existing.scope.clone(),
                    reason_code: "register_takeover_check".into(),
                    tree: existing.clone(),
                    fresh: true,
                    deadline: PlatformDeadline {
                        operation_id: format!("register-takeover:{}", tree.tree_id),
                        phase: "register_takeover".into(),
                        remaining_ms: 2_000,
                        absolute_not_after_utc: None,
                        clock_evidence: ClockEvidence::Verified,
                    },
                },
            );
            if live.status != TreeLivenessStatus::Dead {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "process tree is already registered by a live owner",
                    "處理程序樹已由存活的擁有者註冊",
                    "lifecycle_tree_already_registered",
                ));
            }
            claim::with_verified_held_for_tree(held, state, tree, |_| {
                store.update(
                    TREES_COLLECTION,
                    &tree.tree_id,
                    Some(existing_row.version),
                    &mut |row| {
                        row.fields = encoded.clone();
                        Ok(None)
                    },
                )?;
                untrack_local(local, &existing.lifecycle_claim_ref, &existing.tree_id);
                track_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
                Ok(())
            })?;
        } else {
            claim::with_verified_held_for_tree(held, state, tree, |_| {
                store.insert(
                    TREES_COLLECTION,
                    &InsertRecord {
                        id: tree.tree_id.clone(),
                        fields: encoded,
                    },
                )?;
                track_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
                Ok(())
            })?;
        }
        Ok(TreeRegistrationResult {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: tree.reason_code.clone(),
            status: TreeRegistrationStatus::Registered,
            tree: Some(tree.clone()),
        })
    })();
    let release_res = lock.release();
    match (outcome, release_res) {
        (Ok(res), Ok(())) => Ok(res),
        (Err(err), _) => Err(err),
        (Ok(registered), Err(err)) => {
            // Unlock failed after commit. Acknowledge only this exact encoded
            // write, never compensate by deleting a possible successor.
            if state
                .project_store(project)?
                .get(TREES_COLLECTION, &tree.tree_id)?
                .is_some_and(|row| row.fields == encode_tree(tree))
            {
                Ok(registered)
            } else {
                untrack_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
                Err(err)
            }
        }
    }
}

pub(super) fn deregister_tree(
    state: &dyn StatePorts,
    local: &LocalClaimTrees,
    tree: &ProcessTreeIdentity,
) -> Result<bool> {
    let project = project_of(&tree.scope)?;
    if tree.tree_id.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "tree_id is required for deregistration",
            "取消註冊需要 tree_id",
            "lifecycle_tree_identity_invalid",
        ));
    }
    let options = LockOptions {
        timeout: Duration::from_millis(2_000),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock = state
        .store()
        .acquire_file_lock(&registry_lock_path(project), &options)?;
    let outcome = (|| -> Result<bool> {
        let store = state.project_store(project)?;
        let Some(existing_row) = store.get(TREES_COLLECTION, &tree.tree_id)? else {
            untrack_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
            return Ok(false);
        };
        let existing = decode_tree(&existing_row)?;
        if existing.lifecycle_claim_ref != tree.lifecycle_claim_ref
            || existing.owner_epoch != tree.owner_epoch
            || existing.scope != tree.scope
            || existing.root_pid != tree.root_pid
            || existing.root_start_identity != tree.root_start_identity
            || existing.work_identity_ref != tree.work_identity_ref
        {
            return Err(refusal(
                ErrorCode::Conflict,
                "tree deregistration identity does not match current owner",
                "取消註冊的樹識別與目前擁有者不相符",
                "lifecycle_tree_owner_mismatch",
            ));
        }
        let deleted = store
            .delete(TREES_COLLECTION, &tree.tree_id, Some(existing_row.version))?
            .value;
        untrack_local(local, &tree.lifecycle_claim_ref, &tree.tree_id);
        Ok(deleted)
    })();
    let release_res = lock.release();
    match (outcome, release_res) {
        (Ok(val), Ok(())) => Ok(val),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err),
    }
}

pub(super) fn list_registered_tree_entries(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    limit: Option<usize>,
) -> Result<Vec<(ProcessTreeIdentity, u64)>> {
    let project = project_of(scope)?;
    let store = state.project_store(project)?;
    let rows = if let Some(limit) = limit {
        match store.list_bounded(TREES_COLLECTION, &|_| true, limit, limit + 1)? {
            wefton_state_ports::store::Bounded::Complete(rows) => rows,
            wefton_state_ports::store::Bounded::Exceeded { .. } => {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "Too many registered process trees to quiesce",
                    "已註冊的處理程序樹過多，無法完成靜止",
                    "lifecycle_quiesce_tree_limit",
                ));
            }
        }
    } else {
        store.list(TREES_COLLECTION, &|_| true)?
    };
    let mut entries = Vec::new();
    for row in rows {
        let tree = decode_tree(&row)?;
        if tree.scope == *scope {
            entries.push((tree, row.version));
        }
    }
    entries.sort_by(|a, b| a.0.tree_id.cmp(&b.0.tree_id));
    Ok(entries)
}

pub(super) fn list_registered_trees(
    state: &dyn StatePorts,
    scope: &PlatformScope,
) -> Result<Vec<ProcessTreeIdentity>> {
    Ok(list_registered_tree_entries(state, scope, None)?
        .into_iter()
        .map(|(tree, _)| tree)
        .collect())
}
