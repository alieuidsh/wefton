pub(crate) mod relay;

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, wefton_error};
use wefton_foundation::redact::{RedactionDestination, redact_for_sink, redacted_event_value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRelayBudget {
    pub max_clear_attempts: u32,
    pub max_rows: u32,
    /// One completed protected batch or individual row clear per step.
    pub max_steps: u32,
    /// Window for remaining work after the first clear. Initial waits
    /// share the store's default lock timeout from relay entry.
    pub max_elapsed: std::time::Duration,
    pub rows_used: u32,
    pub steps_used: u32,
    pub cleared: u32,
    pub last_elapsed: std::time::Duration,
}

pub fn relay_audit_obligations(
    state: &dyn crate::store::StatePorts,
    barrier: &std::path::Path,
    project_id: Option<&str>,
    held: &wefton_foundation::redact::HeldValueRegistry,
    budget: &mut crate::audit::AuditRelayBudget,
    elapsed: &dyn Fn() -> std::time::Duration,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    relay::relay_with_barrier(state, barrier, project_id, held, budget, elapsed)
}

const MAX_DATA_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct SanitizedAuditEvent {
    event: wefton_foundation::redact::RedactedEvent,
}

fn too_deep(value: &JsonValue) -> bool {
    let mut stack: Vec<(&JsonValue, usize)> = vec![(value, 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_DATA_DEPTH {
            return true;
        }
        match node {
            JsonValue::Array(items) => stack.extend(items.iter().map(|item| (item, depth + 1))),
            JsonValue::Object(map) => stack.extend(map.values().map(|item| (item, depth + 1))),
            _ => {}
        }
    }
    false
}

fn plain_json(value: &JsonValue) -> JsonValue {
    let mut plain = value.clone();
    let mut stack: Vec<&mut JsonValue> = vec![&mut plain];
    while let Some(node) = stack.pop() {
        if matches!(node, JsonValue::Number(JsonNumber::Float(f)) if !f.is_finite()) {
            *node = JsonValue::Null;
            continue;
        }
        match node {
            JsonValue::Array(items) => stack.extend(items.iter_mut()),
            JsonValue::Object(map) => stack.extend(map.values_mut()),
            _ => {}
        }
    }
    plain
}

pub fn sanitize_audit_event(
    actor: &str,
    action: &str,
    scope: &wefton_foundation::core_error::JsonValue,
    correlation_id: &wefton_foundation::core_error::JsonValue,
    data: &wefton_foundation::core_error::JsonValue,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<crate::audit::SanitizedAuditEvent, wefton_foundation::core_error::WeftonError> {
    for (name, field) in [
        ("scope", scope),
        ("correlationId", correlation_id),
        ("data", data),
    ] {
        if too_deep(field) {
            return Err(wefton_error(
                ErrorCode::InvalidInput,
                &format!("audit {name} is nested deeper than {MAX_DATA_DEPTH} levels"),
                &BTreeMap::new(),
                held,
            ));
        }
    }
    let data = match plain_json(data) {
        JsonValue::Null => JsonValue::Object(BTreeMap::new()),
        other => other,
    };
    let mut fields = BTreeMap::new();
    fields.insert("actor".to_string(), JsonValue::String(actor.to_string()));
    fields.insert("action".to_string(), JsonValue::String(action.to_string()));
    fields.insert("scope".to_string(), plain_json(scope));
    fields.insert("correlationId".to_string(), plain_json(correlation_id));
    fields.insert("data".to_string(), data);

    let event = redact_for_sink(
        RedactionDestination::Audit,
        &JsonValue::Object(fields),
        held,
    );
    Ok(SanitizedAuditEvent { event })
}

pub fn sanitized_audit_event_value(
    event: &crate::audit::SanitizedAuditEvent,
) -> &wefton_foundation::core_error::JsonValue {
    redacted_event_value(&event.event)
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuditRecord {
    pub seq: u64,
    pub ts: std::time::SystemTime,
    pub actor: String,
    pub action: String,
    pub scope: wefton_foundation::core_error::JsonValue,
    pub correlation_id: wefton_foundation::core_error::JsonValue,
    pub data: wefton_foundation::core_error::JsonValue,
    pub prev_hash: String,
    pub hash: String,
    pub raw: wefton_foundation::core_error::JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditVerifyOptions {
    pub active_only: bool,
    pub skip_archive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditBreakReason {
    ChangedBytes,
    MissingSegment,
    ManifestInvalid,
    ManifestEntryInvalid,
    InvalidJson,
    InvalidRecord,
    AuditLinkMismatch,
    SegmentEmpty,
    ManifestFirstSeqMismatch,
    ManifestLastSeqMismatch,
    ManifestFirstPrevHashMismatch,
    ManifestLastHashMismatch,
    ManifestBytesMismatch,
    ManifestSha256Mismatch,
    UnlistedSegment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditVerification {
    pub ok: bool,
    pub count: u64,
    pub broken_at: Option<u64>,
    pub file: Option<std::path::PathBuf>,
    pub seq: Option<u64>,
    pub reason: Option<crate::audit::AuditBreakReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuditArchiveRequest {
    pub older_than_days: f64,
    pub actor: String,
    pub now: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditArchiveResult {
    pub moved: Vec<std::path::PathBuf>,
}

pub trait AuditPort: Send + Sync {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<crate::audit::AuditRecord>, wefton_foundation::core_error::WeftonError>;
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<crate::audit::AuditRecord>, wefton_foundation::core_error::WeftonError>;
    /// The records of these actions, oldest first.
    fn read_actions(
        &self,
        actions: &[&str],
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<crate::audit::AuditRecord>, wefton_foundation::core_error::WeftonError> {
        let mut records = self.read_since(0, on_read)?;
        records.retain(|record| actions.contains(&record.action.as_str()));
        Ok(records)
    }
    fn append(
        &self,
        _event: &crate::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<crate::audit::AuditRecord, wefton_foundation::core_error::WeftonError>;
    fn verify(
        &self,
        _options: &crate::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<crate::audit::AuditVerification, wefton_foundation::core_error::WeftonError>;
    fn archive(
        &self,
        _request: &crate::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<crate::audit::AuditArchiveResult, wefton_foundation::core_error::WeftonError>;
}
