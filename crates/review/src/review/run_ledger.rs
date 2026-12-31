//! Governance run ledger: per-run evidence collection, sealing and verification.
//!
//! Evidence is recorded when it happens, and this module only reads those
//! records. Verdicts, turn records, blind attributions, runtime admission
//! records and anchors are chained at write time through [`chain_append`]:
//! every such row carries a `ledgerBodyHash`, and a per-run chain of entry
//! rows plus a head row preserves the order and each row's hash. A run is
//! identified by `(project, task)`.
//!
//! [`collect`] gathers the run's recorded evidence — verdict events,
//! attributions, per-turn runtime admission records, per-turn resource
//! numbers and consumed approvals — and [`seal`] chains them by hash into
//! one exportable bundle. [`verify_bundle`] recomputes the bundle chain so
//! any edit, deletion or reorder is detected; [`verify_live`] additionally
//! verifies the whole write-time chain from its first entry (every anchor's
//! `prev_tip` included) before comparing against the latest anchor.
//!
//! Sealing happens only at completion: the close paths go through
//! [`prepare_completion`], which verifies the chain (and any earlier seal)
//! first and refuses — writing an audit row — instead of sealing over a
//! failed verification. [`export_run`] never seals: a completed run is
//! exported as the snapshot its completion sealed, after the live records
//! are verified against that seal, and an open run is exported unsealed.

use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::ledger_chain::{
    chain_entry_id, chain_genesis, chain_head_id, chain_row_hash,
};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub use wefton_state_ports::store::ledger_chain::{chain_append, chain_body_hash, commit_chained};

mod chain_export;
mod evidence;
mod seal_anchor;

pub use chain_export::{
    RunExport, SealedRun, chain_entry_change, chain_head_change, chain_next, export_run,
    latest_anchor, seal_and_anchor, seal_completion, verify_chain, verify_live,
};
pub use evidence::{author_alias, collect, seal_attribution, sealed_alias, sealed_attribution};
pub use seal_anchor::{PreparedCompletion, append_anchor, prepare_completion, seal, verify_bundle};

pub const BLIND_REVIEWS_COLLECTION: &str = "blind-reviews";

pub const LEDGER_ANCHORS_COLLECTION: &str = "ledger-anchors";

pub use wefton_state_ports::store::ledger_chain::LEDGER_CHAIN_COLLECTION;

pub const LEDGER_AUDIT_COLLECTION: &str = "ledger-audit";

pub const RUNTIME_ADMISSIONS_COLLECTION: &str = "runtime-admissions";

pub const HOST_RUN_RECORDS_COLLECTION: &str = "host-run-records";

pub const AGENTS_COLLECTION: &str = "agents";

pub const TASKS_COLLECTION: &str = "tasks";

pub const MESSAGES_COLLECTION: &str = "messages";

pub const APPROVALS_COLLECTION: &str = "approvals";

pub const ACTION_AUDIT_COLLECTION: &str = "action-audit";

pub const BUNDLE_SCHEMA: &str = "run-ledger-v1";

pub const BUNDLE_VERSION: u32 = 1;

/// Domain separator for the derived chain genesis. The genesis binds the
/// bundle schema, project, task and export time, so a one-byte change to any
/// header field breaks the first chain link.
const GENESIS_DOMAIN: &str = "run-ledger-genesis-v1";

pub const KIND_RUN: &str = "run";

pub const KIND_VERDICT: &str = "verdict";

pub const KIND_ATTRIBUTION: &str = "attribution";

pub const KIND_CAPABILITY: &str = "capability";

pub const KIND_TURN: &str = "turn";

/// Generic indicator that some turn evidence of the project was not
/// recorded well enough to attribute it to any run.
pub const KIND_TURN_NOT_RECORDED: &str = "turn_not_recorded";

/// What the indicator's `observed` field says.
pub const TURN_EVIDENCE_NOT_RECORDED: &str = "turn_evidence_not_recorded";

pub const KIND_APPROVAL: &str = "approval";

fn kind_order(kind: &str) -> u8 {
    match kind {
        KIND_RUN => 0,
        KIND_VERDICT => 1,
        KIND_ATTRIBUTION => 2,
        KIND_CAPABILITY => 3,
        KIND_TURN => 4,
        KIND_TURN_NOT_RECORDED => 5,
        _ => 6,
    }
}

/// One evidence record awaiting the hash chain: its kind plus its body.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainedBody {
    pub kind: String,
    pub sort_key: String,
    pub body: JsonValue,
}

/// Admittance shown when no turn-admission record exists for an agent:
/// the evidence is stated as not recorded, never invented from a later probe.
pub const ADMISSION_NOT_RECORDED: &str = "admission_not_recorded";

/// Sealed blind-review attribution: the alias the reviewer saw plus the
/// author identity recoverable afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlindAttribution {
    pub request_id: String,
    pub task_id: String,
    pub author_alias: String,
    pub author_identity: String,
    pub reviewer: String,
}

/// An appended export anchor: the chain tip of a past export or run
/// completion. Each anchor links to the previous tip and carries the export
/// time the chain genesis was derived from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerAnchor {
    pub id: String,
    pub task_id: String,
    pub tip: String,
    pub count: u64,
    pub exported_at: std::time::SystemTime,
    pub prev_tip: Option<String>,
    /// The not-recorded turn count sealed with this anchor.
    pub turns_not_recorded: u64,
    /// One content hash per sealed body, keyed by kind and sort key.
    /// Anchors written before this map existed carry `None` and keep the
    /// legacy export behavior: post-seal additions are counted, not shown.
    pub sealed_body_hashes: Option<BTreeMap<String, String>>,
}

/// A verified bundle or live chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub project: String,
    pub task: String,
    pub records: u64,
    pub tip: String,
}

fn refuse(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn field_string(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

fn encode_date(at: &std::time::SystemTime) -> JsonValue {
    let duration = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    JsonValue::Object(BTreeMap::from([
        (
            "nanos".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(duration.subsec_nanos()))),
        ),
        (
            "secs".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(duration.as_secs())),
        ),
    ]))
}

fn decode_date(value: &JsonValue) -> Option<std::time::SystemTime> {
    let JsonValue::Object(fields) = value else {
        return None;
    };
    let secs = field_u64(fields, "secs").unwrap_or(0);
    let nanos = u32::try_from(field_u64(fields, "nanos").unwrap_or(0)).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos))
}

fn row_task_ids(row: &StoredRecord) -> Vec<String> {
    match row.fields.get("taskIds") {
        Some(JsonValue::Array(ids)) => ids
            .iter()
            .filter_map(|id| match id {
                JsonValue::String(id) => Some(id.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether one turn row belongs to this run. The task recorded at turn
/// start is authoritative when present; the stored task list decides
/// otherwise. A row that records no task belongs to no run: it is never
/// tied to a run through its agent.
fn turn_in_scope(row: &StoredRecord, task_id: &str) -> bool {
    if let Some(recorded) = field_string(&row.fields, "taskId") {
        return recorded == task_id;
    }
    row_task_ids(row).iter().any(|id| id == task_id)
}

/// Which stored evidence a collection reads. The live view reads
/// everything. The view at a completion anchor leaves out rows chained
/// after that anchor and uses the not-recorded count sealed with it, so the
/// sealed snapshot can be rebuilt after later verified appends.
#[derive(Debug, Clone, Default)]
struct View {
    exclude: BTreeSet<(String, String)>,
    turns_not_recorded: Option<u64>,
}

impl View {
    fn excludes(&self, collection: &str, id: &str) -> bool {
        self.exclude
            .contains(&(collection.to_string(), id.to_string()))
    }
}

/// How many turn records the live collection reports as not recorded.
pub fn turns_not_recorded(bodies: &[ChainedBody]) -> u64 {
    bodies
        .iter()
        .filter(|body| body.kind == KIND_TURN_NOT_RECORDED)
        .filter_map(|body| match &body.body {
            JsonValue::Object(fields) => field_u64(fields, "count"),
            _ => None,
        })
        .sum()
}

/// Derive the chain genesis from the bundle header: schema, project, task
/// and export time. Verification re-derives it, so any change to those
/// header fields breaks the first link.
fn genesis_hash(
    project: &str,
    task_id: &str,
    exported_at: &std::time::SystemTime,
) -> Result<String, WeftonError> {
    let (canonical, _) = wefton_foundation::core_error::canonical_body_digest(&encode_date(
        exported_at,
    ))
    .map_err(|_| {
        refuse(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "ledger export time is not hashable",
            "ledger_time_unhashable",
        )
    })?;
    let mut input = Vec::with_capacity(canonical.len() + 128);
    input.extend_from_slice(GENESIS_DOMAIN.as_bytes());
    input.push(0);
    input.extend_from_slice(BUNDLE_SCHEMA.as_bytes());
    input.push(0);
    input.extend_from_slice(project.as_bytes());
    input.push(0);
    input.extend_from_slice(task_id.as_bytes());
    input.push(0);
    input.extend_from_slice(&canonical);
    Ok(wefton_foundation::sha256_hex(&input))
}

fn record_hash(prev: &str, seq: u64, kind: &str, body: &JsonValue) -> Result<String, WeftonError> {
    let (canonical, _) =
        wefton_foundation::core_error::canonical_body_digest(body).map_err(|_| {
            refuse(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "ledger record body is not hashable",
                "ledger_body_unhashable",
            )
        })?;
    let mut input = Vec::with_capacity(canonical.len() + 128);
    input.extend_from_slice(BUNDLE_SCHEMA.as_bytes());
    input.push(0);
    input.extend_from_slice(prev.as_bytes());
    input.push(0);
    input.extend_from_slice(seq.to_string().as_bytes());
    input.push(0);
    input.extend_from_slice(kind.as_bytes());
    input.push(0);
    input.extend_from_slice(&canonical);
    Ok(wefton_foundation::sha256_hex(&input))
}

fn bundle_invalid(message: &str, reason: &str) -> WeftonError {
    refuse(
        wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message,
        reason,
    )
}

fn chain_broken(message: &str) -> WeftonError {
    refuse(
        wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message,
        "ledger_chain_broken",
    )
}

/// A row of the run that has no link in the run's chain. The error names
/// the row, in the message and under `unlinkedRow`.
fn row_unlinked(collection: &str, id: &str) -> WeftonError {
    let mut error = chain_broken(&format!(
        "ledger record {collection}/{id} is not linked in the run's chain"
    ));
    error.details.insert(
        "unlinkedRow".to_string(),
        JsonValue::String(format!("{collection}/{id}")),
    );
    error
}

struct ChainEntry {
    seq: u64,
    kind: String,
    source_collection: String,
    source_id: String,
    prev_hash: String,
    row_hash: String,
    body_hash: String,
}

fn decode_chain_entry(row: &StoredRecord) -> Option<ChainEntry> {
    Some(ChainEntry {
        seq: field_u64(&row.fields, "seq")?,
        kind: field_string(&row.fields, "kind")?,
        source_collection: field_string(&row.fields, "source_collection")?,
        source_id: field_string(&row.fields, "source_id")?,
        prev_hash: field_string(&row.fields, "prev_hash")?,
        row_hash: field_string(&row.fields, "row_hash")?,
        body_hash: field_string(&row.fields, "body_hash")?,
    })
}

/// Record a refused completion or export in the run's audit collection.
/// Best-effort: the refusal itself is the primary signal.
pub fn record_chain_failure(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    reason: &str,
    at: std::time::SystemTime,
) {
    let stamp = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let id = format!(
        "failure:{task_id}:{}:{:09}",
        stamp.as_secs(),
        stamp.subsec_nanos()
    );
    let _ = store.insert(
        LEDGER_AUDIT_COLLECTION,
        &InsertRecord {
            id,
            fields: BTreeMap::from([
                ("project".to_string(), text(project)),
                ("task_id".to_string(), text(task_id)),
                ("action".to_string(), text("ledger.verify_refused")),
                ("reason".to_string(), text(reason)),
                ("at".to_string(), encode_date(&at)),
            ]),
        },
    );
}

fn bundle_tip_count(bundle: &JsonValue) -> Result<(String, u64), WeftonError> {
    let JsonValue::Object(header) = bundle else {
        return Err(bundle_invalid(
            "sealed bundle is not an object",
            "ledger_bundle_shape",
        ));
    };
    let tip = field_string(header, "tip")
        .ok_or_else(|| bundle_invalid("sealed bundle has no tip", "ledger_bundle_shape"))?;
    let count = field_u64(header, "count")
        .ok_or_else(|| bundle_invalid("sealed bundle has no count", "ledger_bundle_shape"))?;
    Ok((tip, count))
}

fn sealed_run_changed() -> WeftonError {
    bundle_invalid(
        "the completed run was changed after it was sealed",
        "ledger_anchor_mismatch",
    )
}
