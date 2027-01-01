use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, InsertRecord, StatePorts, StorePort, StoredRecord, default_lock_options,
};

use crate::check_plan::{
    CheckEnvironmentPort, CheckManifest, CheckStepPlan, ExecutionProfile, json_sha256,
    policy_digest, resolve_manifest, task_record_as_json,
};
use crate::verify_checks::CheckDefinition;
use crate::verify_checks::verify_checks_store::check_row;
use crate::verify_exec::{CheckRunEvidence, RunChecksRequest, run_checks};

pub const PHASE_WORKER_PRECHECK: &str = "worker_precheck";
pub const PHASE_HOST_PRECHECK: &str = "host_precheck";
pub const RECEIPT_COLLECTION: &str = "check-receipts";
pub const IDEMPOTENCY_COLLECTION: &str = "check-idempotency";
pub const INDEX_COLLECTION: &str = "check-receipt-index";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPrecheckRequest {
    pub project_id: String,
    pub task_id: String,
    pub actor: String,
    pub expected_version: Option<u64>,
    pub tip: Option<String>,
    pub idempotency_key: Option<String>,
    pub payload_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyPrecheckBeforeReportRequest {
    pub project_id: String,
    pub task_id: String,
    pub actor: String,
    pub expected_task_version: u64,
    pub intended_report_revision: u64,
    pub worker_generation: String,
    pub base: String,
    pub tip: String,
    pub worktree_path: PathBuf,
    pub candidate_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrecheckReportDecision {
    pub checked: bool,
    pub checks: Vec<JsonValue>,
    pub runner_evidence: JsonValue,
    pub worker_receipt_id: Option<String>,
    pub host_receipt_id: Option<String>,
    pub manifest_digest: String,
    pub profile_digest: String,
    pub policy_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckKey {
    pub project_id: String,
    pub task_id: String,
    pub worker_generation: String,
    pub intended_report_revision: u64,
    pub base: String,
    pub tip: String,
    pub manifest_digest: String,
    pub profile_digest: String,
    pub phase: String,
}

impl PrecheckKey {
    pub fn receipt_id(&self) -> String {
        let key_json = JsonValue::Object(BTreeMap::from([
            ("project".into(), JsonValue::String(self.project_id.clone())),
            ("task".into(), JsonValue::String(self.task_id.clone())),
            (
                "workerGeneration".into(),
                JsonValue::String(self.worker_generation.clone()),
            ),
            (
                "intendedReportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(self.intended_report_revision)),
            ),
            ("base".into(), JsonValue::String(self.base.clone())),
            ("tip".into(), JsonValue::String(self.tip.clone())),
            (
                "manifestDigest".into(),
                JsonValue::String(self.manifest_digest.clone()),
            ),
            (
                "profileDigest".into(),
                JsonValue::String(self.profile_digest.clone()),
            ),
            ("phase".into(), JsonValue::String(self.phase.clone())),
        ]));
        format!("rcpt-{}", &json_sha256(&key_json)[..48])
    }
}

fn as_object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn as_str(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn json_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn field_str(record: &StoredRecord, key: &str) -> Option<String> {
    record.fields.get(key).and_then(as_str).map(str::to_owned)
}

/// Whose repository a precheck git call in a seat worktree runs for: the seat
/// plus the project record it verifies against.
// gitrepo-reviewed: seat_repo_for
fn seat_repo_for(
    worktree: &Path,
    project: &StoredRecord,
    state: &dyn StatePorts,
) -> wefton_foundation::git_repo::GitRepo {
    let repo = field_str(project, "repo").filter(|repo| !repo.is_empty());
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields);
    match repo {
        Some(repo) => {
            let path = Path::new(&repo);
            let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                worktree, verified, path,
            );
            wefton_messages::task_lifecycle::with_project_repair(
                whose,
                state.store(),
                project,
                path,
            )
        }
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    }
}

fn nullable_str(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, |s| JsonValue::String(s.to_owned()))
}

fn valid_git_oid(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn index_id(task_id: &str) -> String {
    format!(
        "idx-{}",
        &json_sha256(&JsonValue::String(task_id.to_owned()))[..48]
    )
}

fn idempotency_id(project_id: &str, task_id: &str, key: &str) -> String {
    let payload = JsonValue::Array(vec![
        JsonValue::String(project_id.to_owned()),
        JsonValue::String(task_id.to_owned()),
        JsonValue::String(key.to_owned()),
    ]);
    format!("idem-{}", &json_sha256(&payload)[..48])
}

pub fn worker_generation_of(task: &StoredRecord, agent: Option<&StoredRecord>) -> String {
    let assignee = field_str(task, "assignee").unwrap_or_default();
    let assign_gen = task
        .fields
        .get("assignmentGeneration")
        .and_then(json_u64)
        .unwrap_or(1);
    let attempt = task.fields.get("attempt").and_then(json_u64).unwrap_or(1);
    let agent_gen = agent
        .and_then(|rec| rec.fields.get("generation").and_then(json_u64))
        .unwrap_or(1);
    format!("{assignee}:g{assign_gen}:a{attempt}:ag{agent_gen}")
}

fn intended_report_revision_of(task: &StoredRecord) -> Result<u64, WeftonError> {
    let current = task
        .fields
        .get("reportRevision")
        .or_else(|| task.fields.get("report_revision"))
        .and_then(json_u64)
        .unwrap_or(0);
    current.checked_add(1).ok_or_else(|| {
        bilingual_err(
            ErrorCode::InvalidInput,
            "report_revision_overflow",
            None,
            "report revision is out of range / 回報修訂版本超出範圍",
        )
    })
}

fn project_lock(
    store: &dyn StorePort,
    project_id: &str,
) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    store.acquire_file_lock(
        Path::new(&format!("locks/project-{project_id}.lock")),
        &default_lock_options(),
    )
}

fn upsert_record(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let mut sanitized = fields;
    sanitized.remove("id");
    sanitized.remove("version");
    match store.get(collection, id)? {
        Some(existing) => {
            let next_fields = sanitized.clone();
            store.update(collection, id, Some(existing.version), &mut |stored| {
                stored.fields = next_fields.clone();
                Ok(Some(stored.clone()))
            })?;
        }
        None => {
            match store.insert(
                collection,
                &InsertRecord {
                    id: id.to_owned(),
                    fields: sanitized.clone(),
                },
            ) {
                Ok(_) => {}
                Err(err) if err.code == ErrorCode::Conflict => {
                    if let Some(existing) = store.get(collection, id)? {
                        store.update(collection, id, Some(existing.version), &mut |stored| {
                            stored.fields = sanitized.clone();
                            Ok(Some(stored.clone()))
                        })?;
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

fn bilingual_err(
    code: ErrorCode,
    reason: &str,
    failing_step: Option<&str>,
    message: &str,
) -> WeftonError {
    let mut details = BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.to_owned())),
        ("failingStep".into(), nullable_str(failing_step)),
        ("message".into(), JsonValue::String(message.to_owned())),
    ]);
    details.insert(
        "precheckReason".into(),
        JsonValue::String(reason.to_owned()),
    );
    WeftonError {
        code,
        message: message.to_owned(),
        details,
    }
}

#[path = "precheck_execution.rs"]
mod precheck_execution;
use precheck_execution::*;
fn build_receipt_fields(
    key: &PrecheckKey,
    receipt_id: &str,
    policy_dig: &str,
    manifest: &CheckManifest,
    executed: &ExecutedManifest,
    candidate_digest: Option<&str>,
) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("receiptId".into(), JsonValue::String(receipt_id.to_owned())),
        (
            "projectId".into(),
            JsonValue::String(key.project_id.clone()),
        ),
        ("taskId".into(), JsonValue::String(key.task_id.clone())),
        (
            "workerGeneration".into(),
            JsonValue::String(key.worker_generation.clone()),
        ),
        (
            "intendedReportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(key.intended_report_revision)),
        ),
        ("base".into(), JsonValue::String(key.base.clone())),
        ("tip".into(), JsonValue::String(key.tip.clone())),
        ("candidateDigest".into(), nullable_str(candidate_digest)),
        ("phase".into(), JsonValue::String(key.phase.clone())),
        (
            "manifestVersion".into(),
            JsonValue::Number(JsonNumber::Unsigned(manifest.manifest_version)),
        ),
        (
            "manifestDigest".into(),
            JsonValue::String(manifest.manifest_digest.clone()),
        ),
        (
            "profileId".into(),
            JsonValue::String(manifest.profile_id.clone()),
        ),
        (
            "profileDigest".into(),
            JsonValue::String(manifest.profile_digest.clone()),
        ),
        (
            "policyDigest".into(),
            JsonValue::String(policy_dig.to_owned()),
        ),
        ("status".into(), JsonValue::String(executed.status.clone())),
        ("reason".into(), JsonValue::String(executed.reason.clone())),
        (
            "failingStep".into(),
            nullable_str(executed.failing_step.as_deref()),
        ),
        (
            "message".into(),
            JsonValue::String(executed.message.clone()),
        ),
        (
            "invocationCount".into(),
            JsonValue::Number(JsonNumber::Unsigned(executed.invocation_count)),
        ),
        ("counts".into(), executed.counts_json.clone()),
        (
            "steps".into(),
            JsonValue::Array(executed.steps_json.clone()),
        ),
        (
            "checks".into(),
            JsonValue::Array(executed.check_rows.clone()),
        ),
        (
            "sourceHash".into(),
            nullable_str(executed.source_hash.as_deref()),
        ),
        ("invalidated".into(), JsonValue::Bool(false)),
    ])
}

#[allow(clippy::too_many_arguments)]
fn build_response_json(
    key: &PrecheckKey,
    receipt_id: &str,
    policy_dig: &str,
    manifest: &CheckManifest,
    executed: &ExecutedManifest,
    replayed: bool,
) -> JsonValue {
    let ok = report_gate_accepts_status(&executed.status);
    JsonValue::Object(BTreeMap::from([
        ("v".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
        ("ok".into(), JsonValue::Bool(ok)),
        ("replayed".into(), JsonValue::Bool(replayed)),
        ("phase".into(), JsonValue::String(key.phase.clone())),
        ("status".into(), JsonValue::String(executed.status.clone())),
        ("reason".into(), JsonValue::String(executed.reason.clone())),
        (
            "failingStep".into(),
            nullable_str(executed.failing_step.as_deref()),
        ),
        (
            "message".into(),
            JsonValue::String(executed.message.clone()),
        ),
        ("project".into(), JsonValue::String(key.project_id.clone())),
        ("task".into(), JsonValue::String(key.task_id.clone())),
        ("base".into(), JsonValue::String(key.base.clone())),
        ("tip".into(), JsonValue::String(key.tip.clone())),
        (
            "workerGeneration".into(),
            JsonValue::String(key.worker_generation.clone()),
        ),
        (
            "intendedReportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(key.intended_report_revision)),
        ),
        (
            "manifestVersion".into(),
            JsonValue::Number(JsonNumber::Unsigned(manifest.manifest_version)),
        ),
        (
            "manifestDigest".into(),
            JsonValue::String(manifest.manifest_digest.clone()),
        ),
        (
            "profileId".into(),
            JsonValue::String(manifest.profile_id.clone()),
        ),
        (
            "profileDigest".into(),
            JsonValue::String(manifest.profile_digest.clone()),
        ),
        (
            "policyDigest".into(),
            JsonValue::String(policy_dig.to_owned()),
        ),
        ("receiptId".into(), JsonValue::String(receipt_id.to_owned())),
        (
            "invocationCount".into(),
            JsonValue::Number(JsonNumber::Unsigned(executed.invocation_count)),
        ),
        ("counts".into(), executed.counts_json.clone()),
        (
            "steps".into(),
            JsonValue::Array(executed.steps_json.clone()),
        ),
    ]))
}

fn error_from_precheck_payload(payload: &JsonValue, code: ErrorCode) -> WeftonError {
    let Some(map) = as_object(payload) else {
        return bilingual_err(
            code,
            "precheck_failed",
            None,
            "Precheck failed / 前置檢查失敗",
        );
    };
    let reason = map
        .get("reason")
        .and_then(as_str)
        .unwrap_or("precheck_failed")
        .to_owned();
    let message = map
        .get("message")
        .and_then(as_str)
        .unwrap_or("Precheck failed / 前置檢查失敗")
        .to_owned();
    let failing_step = map.get("failingStep").cloned().unwrap_or(JsonValue::Null);
    let mut details = BTreeMap::new();
    details.insert("reason".into(), JsonValue::String(reason));
    details.insert("failingStep".into(), failing_step);
    details.insert("message".into(), JsonValue::String(message.clone()));
    details.insert("precheckResult".into(), payload.clone());
    if let Some(steps) = map.get("steps") {
        details.insert("steps".into(), steps.clone());
    }
    if let Some(counts) = map.get("counts") {
        details.insert("counts".into(), counts.clone());
    }
    if let Some(dig) = map.get("manifestDigest") {
        details.insert("manifestDigest".into(), dig.clone());
    }
    WeftonError {
        code,
        message,
        details,
    }
}

fn record_index_entry(
    project_store: &dyn StorePort,
    task_id: &str,
    receipt_id: &str,
    key: &PrecheckKey,
    status: &str,
    phase_in_flight: Option<&str>,
) -> Result<(), WeftonError> {
    let idx_id = index_id(task_id);
    let mut active: Vec<JsonValue> = match project_store.get(INDEX_COLLECTION, &idx_id)? {
        Some(existing) => existing
            .fields
            .get("receiptIds")
            .and_then(|v| match v {
                JsonValue::Array(items) => Some(items.clone()),
                _ => None,
            })
            .unwrap_or_default(),
        None => Vec::new(),
    };
    if !active.iter().any(|item| as_str(item) == Some(receipt_id)) {
        active.push(JsonValue::String(receipt_id.to_owned()));
    }
    let fields = BTreeMap::from([
        ("taskId".into(), JsonValue::String(task_id.to_owned())),
        (
            "projectId".into(),
            JsonValue::String(key.project_id.clone()),
        ),
        ("receiptIds".into(), JsonValue::Array(active)),
        (
            "latestReceiptId".into(),
            JsonValue::String(receipt_id.to_owned()),
        ),
        ("latestPhase".into(), JsonValue::String(key.phase.clone())),
        ("latestStatus".into(), JsonValue::String(status.to_owned())),
        ("latestTip".into(), JsonValue::String(key.tip.clone())),
        (
            "latestWorkerGeneration".into(),
            JsonValue::String(key.worker_generation.clone()),
        ),
        (
            "latestIntendedReportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(key.intended_report_revision)),
        ),
        (
            "latestManifestDigest".into(),
            JsonValue::String(key.manifest_digest.clone()),
        ),
        (
            "latestProfileDigest".into(),
            JsonValue::String(key.profile_digest.clone()),
        ),
        ("phaseInFlight".into(), nullable_str(phase_in_flight)),
    ]);
    upsert_record(project_store, INDEX_COLLECTION, &idx_id, fields)
}

pub fn invalidate_receipts(
    state: &dyn StatePorts,
    project_id: &str,
    task_id: &str,
) -> Result<(), WeftonError> {
    let project_store = state.project_store(project_id)?;
    wefton_state_ports::store::project_command(project_store, project_id, false, || {
        let idx_id = index_id(task_id);
        let Some(index) = project_store.get(INDEX_COLLECTION, &idx_id)? else {
            return Ok(());
        };
        let ids: Vec<String> = index
            .fields
            .get("receiptIds")
            .and_then(|v| match v {
                JsonValue::Array(items) => Some(
                    items
                        .iter()
                        .filter_map(|item| as_str(item).map(str::to_owned))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        for rcpt_id in ids {
            if let Some(record) = project_store.get(RECEIPT_COLLECTION, &rcpt_id)? {
                let mut next = record.fields.clone();
                next.insert("invalidated".into(), JsonValue::Bool(true));
                next.insert("status".into(), JsonValue::String("invalidated".into()));
                upsert_record(project_store, RECEIPT_COLLECTION, &rcpt_id, next)?;
            }
        }
        let mut next_idx = index.fields.clone();
        next_idx.insert("phaseInFlight".into(), JsonValue::Null);
        next_idx.insert(
            "latestStatus".into(),
            JsonValue::String("invalidated".into()),
        );
        upsert_record(project_store, INDEX_COLLECTION, &idx_id, next_idx)
    })
}

#[path = "precheck_worker.rs"]
mod precheck_worker;
pub use precheck_worker::run_worker_precheck_step;
#[path = "precheck_report.rs"]
mod precheck_report;
pub use precheck_report::verify_precheck_before_report;
