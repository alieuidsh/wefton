mod outbox;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuidanceStatus {
    Pending,
    Approved,
    Denied,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuidanceDecision {
    Approve,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidanceProposal {
    pub project_id: String,
    pub actor: String,
    pub text: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidanceVersion {
    pub project_id: String,
    pub document_id: String,
    pub version_id: String,
    pub base_version: Option<String>,
    pub content_hash: String,
    pub status: crate::guidance::GuidanceStatus,
    pub evidence_refs: Vec<String>,
    pub audit_ids: Vec<String>,
    pub decided_by: Option<String>,
    pub decided_at: Option<std::time::SystemTime>,
}

#[derive(Clone)]
pub struct GuidanceService {
    _state: std::sync::Arc<dyn StatePorts>,
}

const VERSIONS: &str = "guidance_versions";
const HEADS: &str = "guidance_heads";

#[derive(Debug, Clone, PartialEq, Eq)]
enum DecisionAudit {
    None,
    Pending,
    Durable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredGuidance {
    version: GuidanceVersion,
    text: String,
    decision_audit: DecisionAudit,
    decision_event_id: Option<String>,
}

fn jstr(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn jarr(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|s| jstr(s)).collect())
}

fn field_str(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key)? {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn field_str_list(fields: &BTreeMap<String, JsonValue>, key: &str) -> Vec<String> {
    match fields.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn status_wire(status: &GuidanceStatus) -> &'static str {
    match status {
        GuidanceStatus::Pending => "pending",
        GuidanceStatus::Approved => "approved",
        GuidanceStatus::Denied => "denied",
        GuidanceStatus::Revoked => "revoked",
    }
}

fn status_parse(text: &str) -> GuidanceStatus {
    match text {
        "approved" => GuidanceStatus::Approved,
        "denied" => GuidanceStatus::Denied,
        "revoked" => GuidanceStatus::Revoked,
        _ => GuidanceStatus::Pending,
    }
}

fn audit_wire(audit: &DecisionAudit) -> &'static str {
    match audit {
        DecisionAudit::None => "none",
        DecisionAudit::Pending => "pending",
        DecisionAudit::Durable => "durable",
    }
}

fn audit_parse(text: &str) -> DecisionAudit {
    match text {
        "pending" => DecisionAudit::Pending,
        "durable" => DecisionAudit::Durable,
        _ => DecisionAudit::None,
    }
}

fn err(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), jstr(reason));
    WeftonError {
        code,
        message: message.to_string(),
        details,
    }
}

fn content_hash(text: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn store(store: &dyn StorePort) -> &dyn StorePort {
    store
}

fn stored_to_guidance(record: &StoredRecord) -> Result<StoredGuidance, WeftonError> {
    let fields = &record.fields;
    let text = field_str(fields, "text").unwrap_or_default();
    let version = GuidanceVersion {
        project_id: field_str(fields, "project_id").unwrap_or_default(),
        document_id: field_str(fields, "document_id").unwrap_or_default(),
        version_id: field_str(fields, "version_id").unwrap_or(record.id.clone()),
        base_version: field_str(fields, "base_version"),
        content_hash: field_str(fields, "content_hash").unwrap_or_else(|| content_hash(&text)),
        status: status_parse(&field_str(fields, "status").unwrap_or_default()),
        evidence_refs: field_str_list(fields, "evidence_refs"),
        audit_ids: field_str_list(fields, "audit_ids"),
        decided_by: field_str(fields, "decided_by"),
        decided_at: None,
    };
    Ok(StoredGuidance {
        version,
        text,
        decision_audit: audit_parse(&field_str(fields, "decision_audit").unwrap_or_default()),
        decision_event_id: field_str(fields, "decision_event_id"),
    })
}

fn guidance_fields(stored: &StoredGuidance) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert("project_id".to_string(), jstr(&stored.version.project_id));
    fields.insert("document_id".to_string(), jstr(&stored.version.document_id));
    fields.insert("version_id".to_string(), jstr(&stored.version.version_id));
    if let Some(base) = &stored.version.base_version {
        fields.insert("base_version".to_string(), jstr(base));
    }
    fields.insert(
        "content_hash".to_string(),
        jstr(&stored.version.content_hash),
    );
    fields.insert(
        "status".to_string(),
        jstr(status_wire(&stored.version.status)),
    );
    fields.insert(
        "evidence_refs".to_string(),
        jarr(&stored.version.evidence_refs),
    );
    fields.insert("audit_ids".to_string(), jarr(&stored.version.audit_ids));
    if let Some(by) = &stored.version.decided_by {
        fields.insert("decided_by".to_string(), jstr(by));
    }
    if let Some(id) = &stored.decision_event_id {
        fields.insert("decision_event_id".to_string(), jstr(id));
    }
    fields.insert("text".to_string(), jstr(&stored.text));
    fields.insert(
        "decision_audit".to_string(),
        jstr(audit_wire(&stored.decision_audit)),
    );
    fields
}

fn load_stored(service: &GuidanceService, version_id: &str) -> Result<StoredGuidance, WeftonError> {
    let record = store(service._state.store())
        .get(VERSIONS, version_id)?
        .ok_or_else(|| {
            err(
                ErrorCode::NotFound,
                "guidance version not found",
                "not_found",
            )
        })?;
    stored_to_guidance(&record)
}

fn save_stored(
    service: &GuidanceService,
    stored: &StoredGuidance,
) -> Result<GuidanceVersion, WeftonError> {
    let id = stored.version.version_id.clone();
    let fields = guidance_fields(stored);
    let port = store(service._state.store());
    if port.get(VERSIONS, &id)?.is_some() {
        port.update(VERSIONS, &id, None, &mut |record| {
            record.fields = fields.clone();
            Ok(Some(record.clone()))
        })?;
    } else {
        port.insert(
            VERSIONS,
            &InsertRecord {
                id: id.clone(),
                fields,
            },
        )?;
    }
    Ok(stored.version.clone())
}

fn head_version_id(
    service: &GuidanceService,
    project_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store(service._state.store())
        .get(HEADS, project_id)?
        .and_then(|r| field_str(&r.fields, "head_version_id")))
}

fn set_head(
    service: &GuidanceService,
    project_id: &str,
    document_id: &str,
    head_version_id: &str,
) -> Result<(), WeftonError> {
    let mut fields = BTreeMap::new();
    fields.insert("head_version_id".to_string(), jstr(head_version_id));
    fields.insert("document_id".to_string(), jstr(document_id));
    let port = store(service._state.store());
    if port.get(HEADS, project_id)?.is_some() {
        port.update(HEADS, project_id, None, &mut |record| {
            record.fields = fields.clone();
            Ok(Some(record.clone()))
        })?;
    } else {
        port.insert(
            HEADS,
            &InsertRecord {
                id: project_id.to_string(),
                fields,
            },
        )?;
    }
    Ok(())
}

fn document_id(service: &GuidanceService, project_id: &str) -> Result<String, WeftonError> {
    if let Some(record) = store(service._state.store()).get(HEADS, project_id)?
        && let Some(doc) = field_str(&record.fields, "document_id")
    {
        return Ok(doc);
    }
    Ok(project_id.to_string())
}

fn evidence_exists(service: &GuidanceService, reference: &str) -> Result<bool, WeftonError> {
    let Ok(seq) = reference.parse::<u64>() else {
        return Ok(false);
    };
    if seq == 0 {
        return Ok(false);
    }
    Ok(service
        ._state
        .audit()
        .read_since(seq - 1, &mut |_| {})?
        .iter()
        .any(|record| record.seq == seq))
}

fn human_principal(principal: &str) -> bool {
    principal.starts_with("human:")
}

fn is_active(stored: &StoredGuidance) -> bool {
    stored.version.status == GuidanceStatus::Approved
        && stored.decision_audit == DecisionAudit::Durable
}

pub fn guidance_service(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::guidance::GuidanceService {
    GuidanceService { _state }
}

pub fn max_guidance_bytes() -> usize {
    65_536
}

pub fn propose_guidance(
    service: &crate::guidance::GuidanceService,
    proposal: &crate::guidance::GuidanceProposal,
) -> Result<crate::guidance::GuidanceVersion, wefton_foundation::core_error::WeftonError> {
    if proposal.evidence_refs.is_empty() {
        return Err(err(
            ErrorCode::InvalidInput,
            "guidance proposal requires evidence",
            "evidence_required",
        ));
    }
    for reference in &proposal.evidence_refs {
        if !evidence_exists(service, reference)? {
            return Err(err(
                ErrorCode::NotFound,
                "guidance evidence not found",
                "evidence_missing",
            ));
        }
    }
    if proposal.text.len() > max_guidance_bytes() {
        return Err(err(
            ErrorCode::InvalidInput,
            "guidance text exceeds limit",
            "guidance_too_large",
        ));
    }
    let document_id = document_id(service, &proposal.project_id)?;
    let base_version = head_version_id(service, &proposal.project_id)?;
    let version_id = opaque_id_text(&new_id("guidance")?).to_string();
    let hash = content_hash(&proposal.text);
    let stored = StoredGuidance {
        version: GuidanceVersion {
            project_id: proposal.project_id.clone(),
            document_id: document_id.clone(),
            version_id: version_id.clone(),
            base_version,
            content_hash: hash,
            status: GuidanceStatus::Pending,
            evidence_refs: proposal.evidence_refs.clone(),
            audit_ids: Vec::new(),
            decided_by: None,
            decided_at: None,
        },
        text: proposal.text.clone(),
        decision_audit: DecisionAudit::None,
        decision_event_id: None,
    };
    let version = save_stored(service, &stored)?;
    set_head(service, &proposal.project_id, &document_id, &version_id)?;
    Ok(version)
}

pub fn decide_guidance(
    service: &crate::guidance::GuidanceService,
    version_id: &str,
    principal: &str,
    decision: crate::guidance::GuidanceDecision,
) -> Result<crate::guidance::GuidanceVersion, wefton_foundation::core_error::WeftonError> {
    if !human_principal(principal) {
        return Err(err(
            ErrorCode::Forbidden,
            "guidance decide forbidden",
            "not_decider",
        ));
    }
    outbox::decide(service, version_id, principal, Some(decision))
}

pub fn revoke_guidance(
    service: &crate::guidance::GuidanceService,
    version_id: &str,
    principal: &str,
) -> Result<crate::guidance::GuidanceVersion, wefton_foundation::core_error::WeftonError> {
    if !human_principal(principal) {
        return Err(err(
            ErrorCode::Forbidden,
            "guidance revoke forbidden",
            "not_decider",
        ));
    }
    outbox::decide(service, version_id, principal, None)
}

pub fn replay_guidance(
    service: &crate::guidance::GuidanceService,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let records = store(service._state.store()).list(VERSIONS, &|_| true)?;
    let mut replayed = 0u64;
    for record in records {
        if outbox::has_pending(&record) {
            outbox::relay(service, &record.id)?;
            replayed += 1;
        }
    }
    Ok(replayed)
}

pub fn list_guidance(
    service: &crate::guidance::GuidanceService,
    project_id: &str,
) -> Result<Vec<crate::guidance::GuidanceVersion>, wefton_foundation::core_error::WeftonError> {
    let records = store(service._state.store()).list(VERSIONS, &|record| {
        field_str(&record.fields, "project_id").as_deref() == Some(project_id)
    })?;
    let mut versions: Vec<GuidanceVersion> = records
        .iter()
        .filter_map(|record| stored_to_guidance(record).ok().map(|s| s.version))
        .collect();
    versions.sort_by(|a, b| a.version_id.cmp(&b.version_id));
    Ok(versions)
}

pub fn rollback_guidance(
    service: &crate::guidance::GuidanceService,
    version_id: &str,
    to_version: &str,
) -> Result<crate::guidance::GuidanceVersion, wefton_foundation::core_error::WeftonError> {
    let base = load_stored(service, version_id)?;
    let project_id = base.version.project_id.clone();
    let head = head_version_id(service, &project_id)?;
    if head.as_deref() != Some(version_id) {
        return Err(err(
            ErrorCode::InvalidTransition,
            "guidance rollback stale base",
            "stale_base",
        ));
    }
    let target = load_stored(service, to_version)?;
    let document_id = document_id(service, &project_id)?;
    let new_version_id = opaque_id_text(&new_id("guidance")?).to_string();
    let stored = StoredGuidance {
        version: GuidanceVersion {
            project_id: project_id.clone(),
            document_id,
            version_id: new_version_id.clone(),
            base_version: head,
            content_hash: target.version.content_hash.clone(),
            status: GuidanceStatus::Pending,
            evidence_refs: target.version.evidence_refs.clone(),
            audit_ids: target.version.audit_ids.clone(),
            decided_by: None,
            decided_at: None,
        },
        text: target.text.clone(),
        decision_audit: DecisionAudit::None,
        decision_event_id: None,
    };
    let version = save_stored(service, &stored)?;
    set_head(
        service,
        &project_id,
        &stored.version.document_id,
        &new_version_id,
    )?;
    Ok(version)
}

pub fn active_guidance(
    service: &crate::guidance::GuidanceService,
    project_id: &str,
) -> Result<Option<crate::guidance::GuidanceVersion>, wefton_foundation::core_error::WeftonError> {
    let mut next = head_version_id(service, project_id)?;
    let mut visited = std::collections::BTreeSet::new();
    while let Some(version_id) = next {
        if !visited.insert(version_id.clone()) {
            break;
        }
        let record = service
            ._state
            .store()
            .get(VERSIONS, &version_id)?
            .ok_or_else(|| {
                err(
                    ErrorCode::NotFound,
                    "guidance version not found",
                    "not_found",
                )
            })?;
        if outbox::has_pending(&record) {
            outbox::relay(service, &version_id)?;
        }
        let stored = load_stored(service, &version_id)?;
        if stored.version.project_id != project_id {
            break;
        }
        if is_active(&stored) {
            return Ok(Some(stored.version));
        }
        next = stored.version.base_version;
    }
    Ok(None)
}
