#[derive(Clone)]
pub struct ReceiptStore {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

pub fn receipt_store(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::accounting::ReceiptStore {
    crate::accounting::ReceiptStore { state }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptPurpose {
    Task,
    Priming,
    Compaction,
    Correction,
    Maintenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptOutcome {
    Open,
    Completed,
    Success,
    Failed,
    Cancelled,
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptOpenRequest {
    pub project_id: String,
    pub agent_id: String,
    pub attempt_id: Option<String>,
    pub collector_instance_id: Option<String>,
    pub purpose: crate::accounting::ReceiptPurpose,
    pub started_at: Option<std::time::SystemTime>,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub request_id: Option<String>,
    pub runtime: Option<String>,
    pub host_id: Option<String>,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
}

pub trait ReceiptWriter {
    fn receipt(&self) -> wefton_usage_rules::report::AccountingReceipt;
    fn observe(
        &self,
        _observation: &wefton_foundation::core_error::JsonValue,
    ) -> Result<
        wefton_usage_rules::report::AccountingReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn mark_degraded(
        &self,
        _reason: &str,
    ) -> Result<
        wefton_usage_rules::report::AccountingReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn add_contributor(
        &self,
        _task_id: Option<&str>,
        _request_id: Option<&str>,
    ) -> Result<
        wefton_usage_rules::report::AccountingReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn finish(
        &self,
        _outcome: crate::accounting::ReceiptOutcome,
        _ended_at: std::time::SystemTime,
    ) -> Result<
        wefton_usage_rules::report::AccountingReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub fn open_receipt(
    store: &ReceiptStore,
    request: &ReceiptOpenRequest,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<Box<dyn ReceiptWriter>, wefton_foundation::core_error::WeftonError> {
    open_receipt_with_tasks(store, request, &[], clock)
}

/// Capture every participating task in the initial claim. If the host
/// stops before writing a run end there is still no sole owner to infer.
pub fn open_receipt_with_tasks(
    store: &ReceiptStore,
    request: &ReceiptOpenRequest,
    tasks: &[String],
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<Box<dyn ReceiptWriter>, WeftonError> {
    use wefton_foundation::core_ids::{new_id, opaque_id_text};
    let generated = |prefix| new_id(prefix).map(|id| opaque_id_text(&id).to_owned());
    let attempt = match &request.attempt_id {
        Some(id) if !id.is_empty() => id.clone(),
        Some(_) => return Err(invalid("empty attempt id")),
        None => generated("attempt")?,
    };
    if request.project_id.is_empty() || request.agent_id.is_empty() {
        return Err(invalid("project and agent are required"));
    }
    let collector = match &request.collector_instance_id {
        Some(id) if !id.is_empty() => id.clone(),
        Some(_) => return Err(invalid("empty collector id")),
        None => generated("collector")?,
    };
    let mut contributors: Vec<_> = tasks.iter().filter(|s| !s.is_empty()).cloned().collect();
    contributors.sort();
    contributors.dedup();
    let task_id = if request.task_id.is_none() && contributors.len() == 1 {
        contributors.pop()
    } else {
        request.task_id.clone()
    };
    let receipt = wefton_usage_rules::report::AccountingReceipt {
        project_id: request.project_id.clone(),
        attempt_id: attempt,
        agent_id: request.agent_id.clone(),
        task_id,
        run_id: request.run_id.clone(),
        runtime: request.runtime.clone().unwrap_or_default(),
        started_at: request.started_at.unwrap_or_else(|| clock.now()),
        ended_at: None,
        revision: 0,
        contributors,
        reasons: Vec::new(),
        observations: Vec::new(),
    };
    let writer = StoredWriter {
        store: store.clone(),
        request: request.clone(),
        collector,
        receipt: std::sync::Mutex::new(receipt),
    };
    let scoped = store
        .state
        .project_store(&request.project_id)
        .map_err(storage_error)?;
    let metadata = wefton_state_ports::store::InsertRecord {
        id: "start".into(),
        fields: std::collections::BTreeMap::from([
            (
                "schemaVersion".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "startedAt".into(),
                time(writer.receipt.lock().map_err(|_| unavailable())?.started_at)?,
            ),
        ]),
    };
    match scoped
        .insert("accounting-collection", &metadata)
        .map_err(storage_error)
    {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => {}
        Err(error) => return Err(error),
    }
    let saved = scoped
        .get("accounting-collection", "start")
        .map_err(storage_error)?
        .ok_or_else(unavailable)?;
    if saved.fields.get("schemaVersion") != Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
        || saved
            .fields
            .get("startedAt")
            .and_then(receipt_time)
            .is_none()
    {
        return Err(unavailable());
    }
    writer.publish(&*writer.receipt.lock().map_err(|_| unavailable())?, None)?;
    Ok(Box::new(writer))
}

pub fn compaction_attempt(message: &str) -> String {
    format!(
        "compaction-{}",
        wefton_foundation::sha256_hex(message.as_bytes())
    )
}

/// The host opens revision zero before calling the transport. The first
/// observation, degradation or close is published only after it returns.
/// A display hint left behind by a failed clear cannot outlive that call.
pub fn compaction_in_progress(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    run: &str,
    message: &str,
) -> Result<bool, WeftonError> {
    let attempt = compaction_attempt(message);
    let Some(row) = store.get(RECEIPTS, &namespace(&attempt, 0))? else {
        return Ok(false);
    };
    Ok(row.fields.get("project_id") == Some(&string(project))
        && row.fields.get("agent_id") == Some(&string(agent))
        && row.fields.get("run_id") == Some(&string(run))
        && row.fields.get("request_id") == Some(&string(message))
        && row.fields.get("purpose") == Some(&string("compaction"))
        && store.get(RECEIPTS, &namespace(&attempt, 1))?.is_none())
}

/// A retried host turn can use the result already recorded for its message.
pub fn compaction_succeeded(store: &ReceiptStore, request: &ReceiptOpenRequest) -> bool {
    let Some(attempt) = &request.attempt_id else {
        return false;
    };
    let Ok(scoped) = store.state.project_store(&request.project_id) else {
        return false;
    };
    // A compaction publishes its final receipt after at most one observation.
    [2, 1].into_iter().any(|revision| {
        let Ok(Some(row)) = scoped.get(RECEIPTS, &namespace(attempt, revision)) else {
            return false;
        };
        row.fields.get("project_id") == Some(&string(&request.project_id))
            && row.fields.get("agent_id") == Some(&string(&request.agent_id))
            && row.fields.get("purpose") == Some(&string("compaction"))
            && row.fields.get("outcome") == Some(&string("success"))
            && row.fields.get("request_id") == Some(&optional(&request.request_id))
    })
}

const RECEIPTS: &str = "accounting-receipts";

const NOTICES: &str = "accounting-notices";

const RETENTION: &str = "accounting-retention";
const DAY_WATERMARK_ID: &str = "day-watermark";

const ACCOUNTING_RETENTION_DAYS: u32 = 90;
const RETENTION_SECONDS: u64 = 90 * 24 * 60 * 60;
const MAX_SCAN_ROWS: usize = 10_000;
const DELETE_CHUNK_ROWS: usize = 128;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_usage_rules::report::{AccountingReceipt, ObservationCompleteness, ReceiptObservation};

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}
fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "accounting receipt unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("accounting_receipt_unavailable".into()),
        )]),
    }
}
fn storage_error(error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::Conflict {
        error
    } else {
        unavailable()
    }
}
fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}
fn optional(value: &Option<String>) -> JsonValue {
    value.as_deref().map_or(JsonValue::Null, string)
}
fn time(value: std::time::SystemTime) -> Result<JsonValue, WeftonError> {
    let elapsed = value
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| invalid("receipt time before epoch"))?;
    Ok(JsonValue::Object(std::collections::BTreeMap::from([
        (
            "seconds".into(),
            JsonValue::Number(JsonNumber::Unsigned(elapsed.as_secs())),
        ),
        (
            "nanos".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(elapsed.subsec_nanos()))),
        ),
    ])))
}
fn namespace(attempt: &str, revision: u64) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in attempt.bytes() {
        let _ = write!(result, "{byte:02x}");
    }
    format!("{result}-{revision:020}")
}

struct StoredWriter {
    store: ReceiptStore,
    request: ReceiptOpenRequest,
    collector: String,
    receipt: std::sync::Mutex<AccountingReceipt>,
}
impl StoredWriter {
    fn publish(
        &self,
        receipt: &AccountingReceipt,
        outcome: Option<&ReceiptOutcome>,
    ) -> Result<(), WeftonError> {
        let req = &self.request;
        let mut fields = std::collections::BTreeMap::from([
            ("project_id".into(), string(&receipt.project_id)),
            ("attempt_id".into(), string(&receipt.attempt_id)),
            ("agent_id".into(), string(&receipt.agent_id)),
            ("collector_instance_id".into(), string(&self.collector)),
            (
                "purpose".into(),
                string(match req.purpose {
                    ReceiptPurpose::Task => "task",
                    ReceiptPurpose::Priming => "priming",
                    ReceiptPurpose::Compaction => "compaction",
                    ReceiptPurpose::Correction => "correction",
                    ReceiptPurpose::Maintenance => "maintenance",
                }),
            ),
            (
                "outcome".into(),
                string(match outcome {
                    None | Some(ReceiptOutcome::Open) => "open",
                    Some(ReceiptOutcome::Completed) => "completed",
                    Some(ReceiptOutcome::Success) => "success",
                    Some(ReceiptOutcome::Failed) => "failed",
                    Some(ReceiptOutcome::Cancelled) => "cancelled",
                    Some(ReceiptOutcome::Abandoned) => "abandoned",
                }),
            ),
            (
                "revision".into(),
                JsonValue::Number(JsonNumber::Unsigned(receipt.revision)),
            ),
            ("started_at".into(), time(receipt.started_at)?),
            (
                "ended_at".into(),
                receipt
                    .ended_at
                    .map(time)
                    .transpose()?
                    .unwrap_or(JsonValue::Null),
            ),
            ("task_id".into(), optional(&receipt.task_id)),
            ("run_id".into(), optional(&req.run_id)),
            ("request_id".into(), optional(&req.request_id)),
            ("runtime".into(), optional(&req.runtime)),
            ("host_id".into(), optional(&req.host_id)),
            ("session_id".into(), optional(&req.session_id)),
            ("turn_id".into(), optional(&req.turn_id)),
            (
                "contributors".into(),
                JsonValue::Array(receipt.contributors.iter().map(|v| string(v)).collect()),
            ),
            (
                "reasons".into(),
                JsonValue::Array(receipt.reasons.iter().map(|v| string(v)).collect()),
            ),
        ]);
        fields.insert(
            "observations".into(),
            JsonValue::Array(receipt.observations.iter().map(observation_value).collect()),
        );
        let record = wefton_state_ports::store::InsertRecord {
            id: namespace(&receipt.attempt_id, receipt.revision),
            fields,
        };
        self.store
            .state
            .project_store(&receipt.project_id)
            .map_err(|_| unavailable())?
            .insert(RECEIPTS, &record)
            .map_err(storage_error)?;
        Ok(())
    }
    fn change(
        &self,
        f: impl FnOnce(&mut AccountingReceipt) -> Result<Option<ReceiptOutcome>, WeftonError>,
    ) -> Result<AccountingReceipt, WeftonError> {
        let mut current = self.receipt.lock().map_err(|_| unavailable())?;
        if current.ended_at.is_some() {
            return Err(invalid("receipt is closed"));
        }
        let mut next = current.clone();
        let outcome = f(&mut next)?;
        next.revision = next.revision.checked_add(1).ok_or_else(unavailable)?;
        self.publish(&next, outcome.as_ref())?;
        *current = next.clone();
        Ok(next)
    }
}
impl ReceiptWriter for StoredWriter {
    fn receipt(&self) -> AccountingReceipt {
        self.receipt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn observe(&self, value: &JsonValue) -> Result<AccountingReceipt, WeftonError> {
        let obs = parse_observation(value)?;
        self.change(|receipt| {
            receipt.observations.push(obs);
            Ok(None)
        })
    }
    fn mark_degraded(&self, reason: &str) -> Result<AccountingReceipt, WeftonError> {
        if reason.is_empty() {
            return Err(invalid("empty degradation reason"));
        }
        self.change(|receipt| {
            if !receipt.reasons.iter().any(|v| v == reason) {
                receipt.reasons.push(reason.to_owned());
            }
            Ok(None)
        })
    }
    fn add_contributor(
        &self,
        task_id: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<AccountingReceipt, WeftonError> {
        if request_id.is_some() {
            return Err(invalid("request contributors are unsupported"));
        }
        let task = task_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("task contributor required"))?;
        self.change(|receipt| {
            if !receipt.contributors.iter().any(|v| v == task) {
                receipt.contributors.push(task.to_owned());
            }
            Ok(None)
        })
    }
    fn finish(
        &self,
        outcome: ReceiptOutcome,
        ended_at: std::time::SystemTime,
    ) -> Result<AccountingReceipt, WeftonError> {
        if outcome == ReceiptOutcome::Open {
            return Err(invalid("finish requires a closed outcome"));
        }
        self.change(|receipt| {
            if ended_at < receipt.started_at {
                return Err(invalid("receipt ends before it starts"));
            }
            receipt.ended_at = Some(ended_at);
            Ok(Some(outcome))
        })
    }
}

fn parse_observation(value: &JsonValue) -> Result<ReceiptObservation, WeftonError> {
    let JsonValue::Object(map) = value else {
        return Err(invalid("invalid observation"));
    };
    if map.keys().any(|k| {
        ![
            "contract_id",
            "key",
            "scope",
            "kind",
            "counts",
            "model",
            "provider",
            "completeness",
        ]
        .contains(&k.as_str())
    }) {
        return Err(invalid("unsupported observation field"));
    }
    let required = |key: &str| match map.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(invalid("invalid observation identifier")),
    };
    let counts = match map.get("counts") {
        Some(JsonValue::Object(v)) => v,
        _ => return Err(invalid("invalid observation counts")),
    };
    if counts.keys().any(|k| {
        ![
            "input",
            "output",
            "cache_read",
            "cache_write",
            "total",
            "requests",
        ]
        .contains(&k.as_str())
    }) {
        return Err(invalid("unsupported count"));
    }
    let count = |key: &str| -> Result<Option<String>, WeftonError> {
        match counts.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Ok(Some(v.to_string())),
            Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => Ok(Some(v.to_string())),
            _ => Err(invalid("invalid numeric count")),
        }
    };
    let model = match map.get("model") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Err(invalid("invalid model")),
    };
    let provider = match map.get("provider") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Err(invalid("invalid provider")),
    };
    let completeness = match required("completeness")?.as_str() {
        "partial" => ObservationCompleteness::Partial,
        "unknown" => ObservationCompleteness::Unknown,
        "complete_for_declared_scope" => ObservationCompleteness::CompleteForDeclaredScope,
        _ => return Err(invalid("invalid completeness")),
    };
    Ok(ReceiptObservation {
        contract_id: required("contract_id")?,
        key: required("key")?,
        scope: required("scope")?,
        kind: required("kind")?,
        model,
        provider,
        day: None,
        completeness,
        counts: wefton_usage_rules::aggregate::FieldCounts {
            input: count("input")?,
            output: count("output")?,
            cache_read: count("cache_read")?,
            cache_write: count("cache_write")?,
            total: count("total")?,
            requests: count("requests")?,
            reasoning: count("reasoning")?,
            estimated_input: false,
            estimated_output: false,
            estimated_cache_read: false,
            estimated_cache_write: false,
            estimated_total: false,
            estimated_requests: false,
            estimated_reasoning: false,
        },
        money: Vec::new(),
        reasons: Vec::new(),
    })
}
fn observation_value(obs: &ReceiptObservation) -> JsonValue {
    let counts = &obs.counts;
    let number = |v: &Option<String>| v.as_ref().map_or(JsonValue::Null, |s| string(s));
    JsonValue::Object(std::collections::BTreeMap::from([
        ("contract_id".into(), string(&obs.contract_id)),
        ("key".into(), string(&obs.key)),
        ("scope".into(), string(&obs.scope)),
        ("kind".into(), string(&obs.kind)),
        ("model".into(), optional(&obs.model)),
        ("provider".into(), optional(&obs.provider)),
        (
            "completeness".into(),
            string(match obs.completeness {
                ObservationCompleteness::Partial => "partial",
                ObservationCompleteness::Unknown => "unknown",
                ObservationCompleteness::CompleteForDeclaredScope => "complete_for_declared_scope",
            }),
        ),
        (
            "counts".into(),
            JsonValue::Object(std::collections::BTreeMap::from([
                ("input".into(), number(&counts.input)),
                ("output".into(), number(&counts.output)),
                ("cache_read".into(), number(&counts.cache_read)),
                ("cache_write".into(), number(&counts.cache_write)),
                ("total".into(), number(&counts.total)),
                ("requests".into(), number(&counts.requests)),
            ])),
        ),
    ]))
}

fn decode_observation(value: &JsonValue) -> Option<ReceiptObservation> {
    let mut value = value.clone();
    let JsonValue::Object(ref mut map) = value else {
        return None;
    };
    let Some(JsonValue::Object(counts)) = map.get_mut("counts") else {
        return None;
    };
    for count in counts.values_mut() {
        if let JsonValue::String(text) = count {
            *count = JsonValue::Number(JsonNumber::Unsigned(text.parse().ok()?));
        }
    }
    parse_observation(&value).ok()
}

pub fn read_receipts(
    store: &crate::accounting::ReceiptStore,
    project_id: &str,
) -> Result<wefton_usage_rules::report::ReceiptSet, wefton_foundation::core_error::WeftonError> {
    if project_id.is_empty() {
        return Err(invalid("project is required"));
    }
    let scoped = store
        .state
        .project_store(project_id)
        .map_err(storage_error)?;
    let mut history = history(scoped, project_id)?;
    if history.start.is_none()
        && !history
            .diagnostics
            .iter()
            .any(|d| d == "collection_metadata_invalid")
    {
        history
            .diagnostics
            .push("collection_metadata_invalid".into());
    }
    if history.cutoff.is_none()
        && !history
            .diagnostics
            .iter()
            .any(|d| d == "retention_metadata_invalid")
    {
        history
            .diagnostics
            .push("retention_metadata_invalid".into());
    }
    Ok(wefton_usage_rules::report::ReceiptSet {
        receipts: history
            .rows
            .into_iter()
            .map(|saved| saved.receipt)
            .collect(),
        collection_started_at: history.start,
        retention_cutoff: history.start.into_iter().chain(history.cutoff).max(),
        diagnostics: history.diagnostics,
    })
}

/// The writer's original identities distinguish a second view of a turn
/// from a separate compaction on the same request.
pub(crate) struct SavedReceipt {
    pub receipt: AccountingReceipt,
    pub purpose: String,
    pub outcome: String,
    pub turn: Option<String>,
    pub request: Option<String>,
}

pub(crate) struct History {
    pub rows: Vec<SavedReceipt>,
    pub start: Option<std::time::SystemTime>,
    pub cutoff: Option<std::time::SystemTime>,
    pub diagnostics: Vec<String>,
}

pub(crate) fn history(
    scoped: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<History, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let mut diagnostics = Vec::new();
    let metadata = scoped
        .get("accounting-collection", "start")
        .map_err(storage_error)?;
    let start = metadata.as_ref().and_then(|row| {
        if row.fields.get("schemaVersion") != Some(&JsonValue::Number(JsonNumber::Unsigned(1))) {
            return None;
        }
        row.fields.get("startedAt").and_then(receipt_time)
    });
    let watermark = scoped
        .get(RETENTION, DAY_WATERMARK_ID)
        .map_err(storage_error)?;
    let cutoff = watermark.as_ref().and_then(watermark_time);
    let mut latest = std::collections::BTreeMap::<String, SavedReceipt>::new();
    // Never keep a prefix: a newer (possibly final) revision can be beyond
    // the scan boundary, including for the very first attempt.
    let rows = match scoped
        .list_bounded(RECEIPTS, &|_| true, MAX_SCAN_ROWS, MAX_SCAN_ROWS)
        .map_err(storage_error)?
    {
        Bounded::Complete(rows) => rows,
        Bounded::Exceeded { .. } => {
            diagnostics.push("scan_entry_limit".into());
            Vec::new()
        }
    };
    if start.is_none() && (metadata.is_some() || !rows.is_empty()) {
        diagnostics.push("collection_metadata_invalid".into());
    }
    for row in &rows {
        if matches!(row.fields.get("project_id"), Some(JsonValue::String(id)) if id != project_id) {
            continue;
        }
        let Some(saved) = decode_receipt(row, project_id) else {
            if !diagnostics.iter().any(|d| d == "receipt_read_error") {
                diagnostics.push("receipt_read_error".into());
            }
            continue;
        };
        if latest
            .get(&saved.receipt.attempt_id)
            .is_none_or(|old| old.receipt.revision < saved.receipt.revision)
        {
            latest.insert(saved.receipt.attempt_id.clone(), saved);
        }
    }
    let after = scoped
        .get(RETENTION, DAY_WATERMARK_ID)
        .map_err(storage_error)?;
    let after_cutoff = after.as_ref().and_then(watermark_time);
    if watermark != after {
        diagnostics.push("retention_changed_during_scan".into());
    }
    if (watermark.is_some() && cutoff.is_none()) || (after.is_some() && after_cutoff.is_none()) {
        diagnostics.push("retention_metadata_invalid".into());
    }
    Ok(History {
        rows: latest.into_values().collect(),
        start,
        cutoff: cutoff.into_iter().chain(after_cutoff).max(),
        diagnostics,
    })
}

fn watermark_time(row: &wefton_state_ports::store::StoredRecord) -> Option<std::time::SystemTime> {
    let seconds = row.fields.get("cutoff_seconds")?.clone();
    let nanos = row.fields.get("cutoff_nanos")?.clone();
    receipt_time(&JsonValue::Object(std::collections::BTreeMap::from([
        ("seconds".into(), seconds),
        ("nanos".into(), nanos),
    ])))
}

fn decode_receipt(
    row: &wefton_state_ports::store::StoredRecord,
    project: &str,
) -> Option<SavedReceipt> {
    let parsed = parse_receipt(row).ok()?;
    let required = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let optional = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) => Some(Some(s.clone())),
        None | Some(JsonValue::Null) => Some(None),
        _ => None,
    };
    let strings = |key: &str| match row.fields.get(key) {
        Some(JsonValue::Array(values)) => values
            .iter()
            .map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let project_id = required("project_id")?;
    let attempt_id = required("attempt_id")?;
    let _collector = required("collector_instance_id")?;
    let purpose = required("purpose")?;
    if project_id != project
        || row.id != namespace(&attempt_id, parsed.revision)
        || !matches!(
            purpose.as_str(),
            "task" | "priming" | "compaction" | "correction" | "maintenance"
        )
        || parsed
            .ended_at
            .is_some_and(|ended| ended < parsed.started_at)
    {
        return None;
    }
    let observations = match row.fields.get("observations") {
        Some(JsonValue::Array(values)) => values
            .iter()
            .map(decode_observation)
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    Some(SavedReceipt {
        purpose,
        outcome: required("outcome")?,
        turn: optional("turn_id")?,
        request: optional("request_id")?,
        receipt: AccountingReceipt {
            project_id,
            attempt_id,
            agent_id: required("agent_id")?,
            task_id: optional("task_id")?,
            run_id: optional("run_id")?,
            runtime: optional("runtime")?.unwrap_or_default(),
            started_at: parsed.started_at,
            ended_at: parsed.ended_at,
            revision: parsed.revision,
            contributors: strings("contributors")?,
            reasons: strings("reasons")?,
            observations,
        },
    })
}

pub fn accounting_retention_days() -> u32 {
    ACCOUNTING_RETENTION_DAYS
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionResult {
    pub removed: u64,
    pub pinned: u64,
    pub diagnostics: Vec<String>,
    pub removed_notices: u64,
}

pub fn prune_receipts(
    store: &crate::accounting::ReceiptStore,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<crate::accounting::RetentionResult, wefton_foundation::core_error::WeftonError> {
    if project_id.is_empty() {
        return Err(invalid("project is required"));
    }
    let cutoff = retention_cutoff(now);
    let scoped = store
        .state
        .project_store(project_id)
        .map_err(storage_error)?;
    publish_day_watermark(scoped, now, cutoff)?;
    let mut result = RetentionResult {
        removed: 0,
        pinned: 0,
        diagnostics: Vec::new(),
        removed_notices: 0,
    };
    let receipts = scoped.list(RECEIPTS, &|_| true).map_err(storage_error)?;
    let mut receipt_deletes: Vec<(String, u64)> = Vec::new();
    let mut attempts: std::collections::BTreeMap<
        String,
        Vec<&wefton_state_ports::store::StoredRecord>,
    > = std::collections::BTreeMap::new();
    for (index, row) in receipts.iter().enumerate() {
        if index >= MAX_SCAN_ROWS {
            result.diagnostics.push(format!(
                "{RECEIPTS} scan bound hit at {MAX_SCAN_ROWS} rows; remaining rows kept"
            ));
            break;
        }
        match row.fields.get("attempt_id") {
            Some(JsonValue::String(attempt)) if !attempt.is_empty() => {
                attempts.entry(attempt.clone()).or_default().push(row);
            }
            _ => result.diagnostics.push(format!(
                "unreadable {RECEIPTS} row {}: missing attempt_id",
                row.id
            )),
        }
    }
    for rows in attempts.values() {
        match classify_attempt(rows, cutoff, &mut result.diagnostics) {
            AttemptClass::Remove(targets) => receipt_deletes.extend(targets),
            AttemptClass::Keep => {}
            AttemptClass::Pinned => result.pinned = result.pinned.saturating_add(1),
        }
    }
    result.removed = delete_in_chunks(scoped, RECEIPTS, &receipt_deletes)?;
    let notices = scoped.list(NOTICES, &|_| true).map_err(storage_error)?;
    let mut notice_deletes: Vec<(String, u64)> = Vec::new();
    for (index, row) in notices.iter().enumerate() {
        if index >= MAX_SCAN_ROWS {
            result.diagnostics.push(format!(
                "{NOTICES} scan bound hit at {MAX_SCAN_ROWS} rows; remaining rows kept"
            ));
            break;
        }
        match classify_notice(row, cutoff) {
            NoticeClass::Remove => notice_deletes.push((row.id.clone(), row.version)),
            NoticeClass::Keep => {}
            NoticeClass::Unreadable(reason) => result
                .diagnostics
                .push(format!("unreadable {NOTICES} row {}: {reason}", row.id)),
        }
    }
    result.removed_notices = delete_in_chunks(scoped, NOTICES, &notice_deletes)?;
    Ok(result)
}

fn retention_cutoff(now: std::time::SystemTime) -> std::time::SystemTime {
    now.checked_sub(std::time::Duration::from_secs(RETENTION_SECONDS))
        .unwrap_or(std::time::UNIX_EPOCH)
}

fn utc_day(at: std::time::SystemTime) -> String {
    let nanos = match at.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    let secs = nanos.div_euclid(1_000_000_000) as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn publish_day_watermark(
    store: &dyn wefton_state_ports::store::StorePort,
    now: std::time::SystemTime,
    cutoff: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let elapsed = cutoff
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let fields = std::collections::BTreeMap::from([
        ("day".into(), string(&utc_day(now))),
        (
            "cutoff_seconds".into(),
            JsonValue::Number(JsonNumber::Unsigned(elapsed.as_secs())),
        ),
        (
            "cutoff_nanos".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(elapsed.subsec_nanos()))),
        ),
    ]);
    let record = wefton_state_ports::store::InsertRecord {
        id: DAY_WATERMARK_ID.into(),
        fields,
    };
    match store.insert(RETENTION, &record).map_err(storage_error) {
        Ok(_) => return Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => {}
        Err(error) => return Err(error),
    }
    let current = store
        .get(RETENTION, DAY_WATERMARK_ID)
        .map_err(storage_error)?
        .ok_or_else(unavailable)?;
    let previous = watermark_time(&current).ok_or_else(unavailable)?;
    if cutoff > previous {
        store
            .update(
                RETENTION,
                DAY_WATERMARK_ID,
                Some(current.version),
                &mut |row| {
                    row.fields = record.fields.clone();
                    Ok(Some(row.clone()))
                },
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

enum AttemptClass {
    Remove(Vec<(String, u64)>),
    Keep,
    Pinned,
}

struct ParsedReceipt<'a> {
    row: &'a wefton_state_ports::store::StoredRecord,
    revision: u64,
    outcome_open: bool,
    started_at: std::time::SystemTime,
    ended_at: Option<std::time::SystemTime>,
}

enum NoticeClass {
    Remove,
    Keep,
    Unreadable(String),
}

fn receipt_time(value: &JsonValue) -> Option<std::time::SystemTime> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let seconds = match map.get("seconds") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => return None,
    };
    let nanos = match map.get("nanos") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => return None,
    };
    if nanos >= 1_000_000_000 {
        return None;
    }
    let nanos = u32::try_from(nanos).ok()?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
}

fn parse_receipt(
    row: &wefton_state_ports::store::StoredRecord,
) -> Result<ParsedReceipt<'_>, &'static str> {
    let outcome = match row.fields.get("outcome") {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => return Err("missing outcome"),
    };
    let outcome_open = outcome == "open";
    if !outcome_open
        && !matches!(
            outcome,
            "completed" | "success" | "failed" | "cancelled" | "abandoned"
        )
    {
        return Err("unknown outcome");
    }
    let revision = match row.fields.get("revision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => return Err("missing revision"),
    };
    let started_at = match row.fields.get("started_at").and_then(receipt_time) {
        Some(started) => started,
        None => return Err("missing started_at"),
    };
    let ended_at = match row.fields.get("ended_at") {
        None | Some(JsonValue::Null) => None,
        Some(value) => Some(receipt_time(value).ok_or("invalid ended_at")?),
    };
    if outcome_open && ended_at.is_some() {
        return Err("open receipt with end time");
    }
    if !outcome_open && ended_at.is_none() {
        return Err("closed receipt without end time");
    }
    Ok(ParsedReceipt {
        row,
        revision,
        outcome_open,
        started_at,
        ended_at,
    })
}

fn classify_attempt(
    rows: &[&wefton_state_ports::store::StoredRecord],
    cutoff: std::time::SystemTime,
    diagnostics: &mut Vec<String>,
) -> AttemptClass {
    let mut parsed: Vec<ParsedReceipt<'_>> = Vec::new();
    for row in rows {
        match parse_receipt(row) {
            Ok(entry) => parsed.push(entry),
            Err(reason) => {
                diagnostics.push(format!("unreadable {RECEIPTS} row {}: {reason}", row.id))
            }
        }
    }
    let Some(latest) = parsed.iter().max_by_key(|entry| entry.revision) else {
        return AttemptClass::Keep;
    };
    if latest.outcome_open {
        return if latest.started_at < cutoff {
            AttemptClass::Pinned
        } else {
            AttemptClass::Keep
        };
    }
    if latest.ended_at.is_some_and(|ended| ended < cutoff) {
        AttemptClass::Remove(
            parsed
                .iter()
                .map(|entry| (entry.row.id.clone(), entry.row.version))
                .collect(),
        )
    } else {
        AttemptClass::Keep
    }
}

fn notice_month_start(month: &str) -> Option<std::time::SystemTime> {
    let bytes = month.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let mut value = 0i64;
        for byte in &bytes[range] {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i64::from(byte - b'0');
        }
        Some(value)
    };
    let year = digits(0..4)?;
    let mon = digits(5..7)?;
    if !(1..=12).contains(&mon) {
        return None;
    }
    let adjusted = year - i64::from(mon <= 2);
    let era = adjusted.div_euclid(400);
    let yoe = adjusted - era * 400;
    let mp = (mon + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days.checked_mul(86_400)?;
    if secs >= 0 {
        let secs = u64::try_from(secs).ok()?;
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs))
    } else {
        let secs = u64::try_from(secs.checked_neg()?).ok()?;
        std::time::UNIX_EPOCH.checked_sub(std::time::Duration::from_secs(secs))
    }
}

fn classify_notice(
    row: &wefton_state_ports::store::StoredRecord,
    cutoff: std::time::SystemTime,
) -> NoticeClass {
    let month = match row.fields.get("month") {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => return NoticeClass::Unreadable("missing month".into()),
    };
    if notice_month_start(month).is_none() {
        return NoticeClass::Unreadable("invalid month".into());
    }

    let year: i64 = month[0..4].parse().unwrap_or_default();
    let mon: i64 = month[5..7].parse().unwrap_or_default();
    let (next_year, next_mon) = if mon == 12 {
        (year + 1, 1)
    } else {
        (year, mon + 1)
    };
    match notice_month_start(&format!("{next_year:04}-{next_mon:02}")) {
        Some(next_start) if next_start <= cutoff => NoticeClass::Remove,
        Some(_) => NoticeClass::Keep,
        None => NoticeClass::Unreadable("invalid month".into()),
    }
}

fn delete_in_chunks(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    targets: &[(String, u64)],
) -> Result<u64, WeftonError> {
    let mut removed = 0u64;
    let mut single = false;
    for chunk in targets.chunks(DELETE_CHUNK_ROWS) {
        if !single {
            let changes: Vec<wefton_state_ports::store::AuditedChange> = chunk
                .iter()
                .map(
                    |(id, version)| wefton_state_ports::store::AuditedChange::Delete {
                        collection: collection.to_owned(),
                        id: id.clone(),
                        version: *version,
                    },
                )
                .collect();
            match store.commit_batch(&changes) {
                Ok(_) => {
                    removed = removed.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
                    continue;
                }
                Err(error) if error.code == ErrorCode::Unsupported => {
                    single = true;
                }
                Err(error) => return Err(error),
            }
        }
        for (id, version) in chunk {
            if store.delete(collection, id, Some(*version))?.value {
                removed = removed.saturating_add(1);
            }
        }
    }
    Ok(removed)
}

impl wefton_feature_ports::usage_reading::TokenSource for ReceiptStore {
    fn snapshot(
        &self,
        project_id: &str,
    ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
        if project_id.is_empty() {
            return Err(invalid("project is required"));
        }
        crate::report_service::token_snapshot(self.state.as_ref(), project_id)
    }
}
