use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::InsertRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizationStatus {
    Proposed,
    Evaluating,
    Unverified,
    NoGain,
    ReviewPending,
    Refused,
    Ready,
    Adopted,
    RolledBack,
    Withdrawn,
}

impl OptimizationStatus {
    fn as_str(&self) -> &'static str {
        match self {
            OptimizationStatus::Proposed => "PROPOSED",
            OptimizationStatus::Evaluating => "EVALUATING",
            OptimizationStatus::Unverified => "UNVERIFIED",
            OptimizationStatus::NoGain => "NO-GAIN",
            OptimizationStatus::ReviewPending => "REVIEW-PENDING",
            OptimizationStatus::Refused => "REFUSED",
            OptimizationStatus::Ready => "READY",
            OptimizationStatus::Adopted => "ADOPTED",
            OptimizationStatus::RolledBack => "ROLLED-BACK",
            OptimizationStatus::Withdrawn => "WITHDRAWN",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "PROPOSED" => Some(OptimizationStatus::Proposed),
            "EVALUATING" => Some(OptimizationStatus::Evaluating),
            "UNVERIFIED" => Some(OptimizationStatus::Unverified),
            "NO-GAIN" => Some(OptimizationStatus::NoGain),
            "REVIEW-PENDING" => Some(OptimizationStatus::ReviewPending),
            "REFUSED" => Some(OptimizationStatus::Refused),
            "READY" => Some(OptimizationStatus::Ready),
            "ADOPTED" => Some(OptimizationStatus::Adopted),
            "ROLLED-BACK" => Some(OptimizationStatus::RolledBack),
            "WITHDRAWN" => Some(OptimizationStatus::Withdrawn),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizationReason {
    TaskInvalid,
    InsufficientData,
    IncompletePairs,
    NoGain,
    ReviewRefused,
    NotIndependent,
    CapacityUnavailable,
    StaleBaseline,
    RollbackVerificationFailed,
}

impl OptimizationReason {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "task_invalid" => Some(OptimizationReason::TaskInvalid),
            "insufficient_data" => Some(OptimizationReason::InsufficientData),
            "incomplete_pairs" => Some(OptimizationReason::IncompletePairs),
            "no_gain" => Some(OptimizationReason::NoGain),
            "review_refused" => Some(OptimizationReason::ReviewRefused),
            "not_independent" => Some(OptimizationReason::NotIndependent),
            "capacity_unavailable" => Some(OptimizationReason::CapacityUnavailable),
            "stale_baseline" => Some(OptimizationReason::StaleBaseline),
            "rollback_verification_failed" => Some(OptimizationReason::RollbackVerificationFailed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizationOp {
    Propose {
        project_id: String,
        actor: String,
        change_id: String,
        artifact: String,
        baseline: String,
        candidate: String,
        evidence: Vec<String>,
    },
    Evaluate {
        project_id: String,
        actor: String,
        change_id: String,
        dataset: String,
        key: String,
    },
    Adopt {
        project_id: String,
        actor: String,
        change_id: String,
        key: String,
    },
    Rollback {
        project_id: String,
        actor: String,
        change_id: String,
        key: String,
    },
    Status {
        project_id: String,
        actor: String,
        change_id: String,
    },
}

impl OptimizationOp {
    fn project_id(&self) -> &str {
        match self {
            OptimizationOp::Propose { project_id, .. } => project_id,
            OptimizationOp::Evaluate { project_id, .. } => project_id,
            OptimizationOp::Adopt { project_id, .. } => project_id,
            OptimizationOp::Rollback { project_id, .. } => project_id,
            OptimizationOp::Status { project_id, .. } => project_id,
        }
    }

    fn actor(&self) -> &str {
        match self {
            OptimizationOp::Propose { actor, .. } => actor,
            OptimizationOp::Evaluate { actor, .. } => actor,
            OptimizationOp::Adopt { actor, .. } => actor,
            OptimizationOp::Rollback { actor, .. } => actor,
            OptimizationOp::Status { actor, .. } => actor,
        }
    }

    fn change_id(&self) -> &str {
        match self {
            OptimizationOp::Propose { change_id, .. } => change_id,
            OptimizationOp::Evaluate { change_id, .. } => change_id,
            OptimizationOp::Adopt { change_id, .. } => change_id,
            OptimizationOp::Rollback { change_id, .. } => change_id,
            OptimizationOp::Status { change_id, .. } => change_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackVerification {
    Pending,
    Pass,
    Failed,
}

impl RollbackVerification {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "PENDING" => Some(RollbackVerification::Pending),
            "PASS" => Some(RollbackVerification::Pass),
            "FAILED" => Some(RollbackVerification::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdoptionRecord {
    pub actor: String,
    pub key: String,
    pub time: std::time::SystemTime,
    pub evidence: Vec<String>,
    pub metric: String,
    pub interval: (f64, f64),
    pub review_id: String,
    pub baseline: String,
    pub candidate: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeStatus {
    pub schema_version: u32,
    pub id: String,
    pub status: crate::prompt_ab::OptimizationStatus,
    pub reason: Option<crate::prompt_ab::OptimizationReason>,
    pub evidence_refs: Vec<String>,
    pub next_action: Option<String>,
    pub verification: Option<crate::prompt_ab::RollbackVerification>,
}

fn get_string_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    fields.get(key).and_then(|v| match v {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    })
}

fn get_string_value(v: &JsonValue) -> Option<String> {
    match v {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn get_array_field<'a>(
    fields: &'a BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a Vec<JsonValue>> {
    fields.get(key).and_then(|v| match v {
        JsonValue::Array(arr) => Some(arr),
        _ => None,
    })
}

fn operation_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn stale_baseline() -> WeftonError {
    operation_error(
        ErrorCode::StaleEpoch,
        "Active artifact changed; evaluate against the new baseline before adoption or rollback.",
    )
}

pub fn apply(
    input: &crate::prompt_ab::OptimizationOp,
    store: &dyn wefton_state_ports::store::StorePort,
    _now: std::time::SystemTime,
) -> Result<crate::prompt_ab::ChangeStatus, wefton_foundation::core_error::WeftonError> {
    let project_id = input.project_id();
    let actor = input.actor();
    let change_id = input.change_id();
    if project_id.trim().is_empty() || actor.trim().is_empty() || change_id.trim().is_empty() {
        return Err(operation_error(
            ErrorCode::InvalidInput,
            "Project, actor and change are required",
        ));
    }

    match input {
        OptimizationOp::Propose {
            artifact,
            baseline,
            candidate,
            evidence,
            ..
        } => {
            if artifact.trim().is_empty()
                || baseline.trim().is_empty()
                || candidate.trim().is_empty()
                || evidence.is_empty()
                || evidence.iter().any(|item| item.trim().is_empty())
            {
                return Err(operation_error(
                    ErrorCode::InvalidInput,
                    "Proposal requires artifact, baseline, candidate and evidence",
                ));
            }
            let proposal_id = format!("{}-proposal", change_id);
            if store.get("optimizations", &proposal_id)?.is_some() {
                return Err(operation_error(
                    ErrorCode::Conflict,
                    "Proposal already exists",
                ));
            }
            let mut fields = BTreeMap::new();
            fields.insert(
                "project_id".to_string(),
                JsonValue::String(project_id.to_string()),
            );
            fields.insert("actor".to_string(), JsonValue::String(actor.to_string()));
            fields.insert(
                "change_id".to_string(),
                JsonValue::String(change_id.to_string()),
            );
            fields.insert("artifact".to_string(), JsonValue::String(artifact.clone()));
            fields.insert("baseline".to_string(), JsonValue::String(baseline.clone()));
            fields.insert(
                "candidate".to_string(),
                JsonValue::String(candidate.clone()),
            );
            fields.insert(
                "evidence".to_string(),
                JsonValue::Array(
                    evidence
                        .iter()
                        .map(|e| JsonValue::String(e.clone()))
                        .collect(),
                ),
            );
            fields.insert(
                "status".to_string(),
                JsonValue::String(OptimizationStatus::Proposed.as_str().to_string()),
            );

            let insert = InsertRecord {
                id: proposal_id.clone(),
                fields,
            };
            store.insert("optimizations", &insert)?;

            Ok(ChangeStatus {
                schema_version: 1,
                id: change_id.to_string(),
                status: OptimizationStatus::Proposed,
                reason: None,
                evidence_refs: evidence.clone(),
                next_action: None,
                verification: None,
            })
        }
        OptimizationOp::Evaluate { dataset, key, .. } => {
            if dataset.trim().is_empty() || key.trim().is_empty() {
                return Err(operation_error(
                    ErrorCode::InvalidInput,
                    "Evaluate requires dataset and key",
                ));
            }
            let proposal_id = format!("{}-proposal", change_id);
            let record = store
                .get("optimizations", &proposal_id)?
                .ok_or_else(|| WeftonError {
                    code: ErrorCode::NotFound,
                    message: "Proposal not found".to_string(),
                    details: BTreeMap::new(),
                })?;

            if get_string_field(&record.fields, "project_id").as_deref() != Some(project_id) {
                return Err(operation_error(ErrorCode::NotFound, "Proposal not found"));
            }
            if !matches!(
                get_string_field(&record.fields, "status").as_deref(),
                Some("PROPOSED" | "EVALUATING")
            ) {
                return Err(operation_error(
                    ErrorCode::Conflict,
                    "Completed proposal cannot be evaluated",
                ));
            }
            let mut updated = record.clone();
            updated.fields.insert(
                "status".to_string(),
                JsonValue::String(OptimizationStatus::Evaluating.as_str().to_string()),
            );
            updated
                .fields
                .insert("dataset".to_string(), JsonValue::String(dataset.clone()));
            updated
                .fields
                .insert("key".to_string(), JsonValue::String(key.clone()));

            store.update(
                "optimizations",
                &proposal_id,
                Some(record.version),
                &mut |r| {
                    *r = updated.clone();
                    Ok(Some(r.clone()))
                },
            )?;

            Ok(ChangeStatus {
                schema_version: 1,
                id: change_id.to_string(),
                status: OptimizationStatus::Evaluating,
                reason: None,
                evidence_refs: vec![],
                next_action: None,
                verification: None,
            })
        }
        OptimizationOp::Adopt { key, .. } => {
            if key.trim().is_empty() {
                return Err(operation_error(
                    ErrorCode::InvalidInput,
                    "Adopt requires key",
                ));
            }
            let proposal_id = format!("{}-proposal", change_id);
            let proposal = store
                .get("optimizations", &proposal_id)?
                .ok_or_else(|| operation_error(ErrorCode::NotFound, "Proposal not found"))?;
            if get_string_field(&proposal.fields, "project_id").as_deref() != Some(project_id) {
                return Err(operation_error(
                    ErrorCode::Conflict,
                    "Proposal belongs to another project",
                ));
            }
            let baseline = get_string_field(&proposal.fields, "baseline").ok_or_else(|| {
                operation_error(ErrorCode::InvalidInput, "Proposal missing baseline")
            })?;
            let candidate = get_string_field(&proposal.fields, "candidate").ok_or_else(|| {
                operation_error(ErrorCode::InvalidInput, "Proposal missing candidate")
            })?;
            let adoption_id = format!("{}-adoption", key);
            if let Some(existing) = store.get("adoptions", &adoption_id)? {
                let matches = get_string_field(&existing.fields, "project_id").as_deref()
                    == Some(project_id)
                    && get_string_field(&existing.fields, "change_id").as_deref()
                        == Some(change_id)
                    && get_string_field(&existing.fields, "actor").as_deref() == Some(actor)
                    && get_string_field(&existing.fields, "baseline").as_deref()
                        == Some(baseline.as_str())
                    && get_string_field(&existing.fields, "candidate").as_deref()
                        == Some(candidate.as_str());
                if !matches {
                    return Err(operation_error(
                        ErrorCode::Conflict,
                        "Reusing an adoption key with a different payload returns conflict",
                    ));
                }
                let active = store.get("active_artifact", &format!("{}-active", project_id))?;
                if active
                    .as_ref()
                    .and_then(|record| get_string_field(&record.fields, "artifact_id"))
                    .as_deref()
                    != Some(candidate.as_str())
                {
                    return Err(stale_baseline());
                }
                return Ok(ChangeStatus {
                    schema_version: 1,
                    id: change_id.to_string(),
                    status: OptimizationStatus::Adopted,
                    reason: None,
                    evidence_refs: get_array_field(&existing.fields, "evidence")
                        .map(|values| values.iter().filter_map(get_string_value).collect())
                        .unwrap_or_default(),
                    next_action: None,
                    verification: None,
                });
            }
            if get_string_field(&proposal.fields, "status").as_deref() != Some("READY") {
                return Err(operation_error(
                    ErrorCode::Conflict,
                    "Proposal is not READY",
                ));
            }
            let active = store.get("active_artifact", &format!("{}-active", project_id))?;
            if active
                .as_ref()
                .and_then(|record| get_string_field(&record.fields, "artifact_id"))
                .as_deref()
                != Some(baseline.as_str())
            {
                return Err(stale_baseline());
            }
            Err(operation_error(
                ErrorCode::Unsupported,
                "Atomic adoption and review evidence are unavailable",
            ))
        }
        OptimizationOp::Rollback { key, .. } => {
            if key.trim().is_empty() {
                return Err(operation_error(
                    ErrorCode::InvalidInput,
                    "Rollback requires key",
                ));
            }
            let records = store.list("adoptions", &|_| true)?;
            let adoption = records
                .iter()
                .find(|record| {
                    get_string_field(&record.fields, "project_id").as_deref() == Some(project_id)
                        && get_string_field(&record.fields, "change_id").as_deref()
                            == Some(change_id)
                })
                .ok_or_else(|| operation_error(ErrorCode::NotFound, "Adoption record not found"))?;
            let candidate = get_string_field(&adoption.fields, "candidate").ok_or_else(|| {
                operation_error(ErrorCode::InvalidInput, "Invalid adoption record")
            })?;
            let active = store.get("active_artifact", &format!("{}-active", project_id))?;
            let rollback_id = format!("{}-rollback", key);
            if let Some(existing) = store.get("rollbacks", &rollback_id)? {
                let matches = get_string_field(&existing.fields, "project_id").as_deref()
                    == Some(project_id)
                    && get_string_field(&existing.fields, "change_id").as_deref()
                        == Some(change_id)
                    && get_string_field(&existing.fields, "actor").as_deref() == Some(actor);
                if !matches {
                    return Err(operation_error(
                        ErrorCode::Conflict,
                        "Rollback key belongs to another operation",
                    ));
                }
                let parent = get_string_field(&adoption.fields, "baseline").ok_or_else(|| {
                    operation_error(ErrorCode::InvalidInput, "Invalid adoption record")
                })?;
                if active
                    .as_ref()
                    .and_then(|record| get_string_field(&record.fields, "artifact_id"))
                    .as_deref()
                    != Some(parent.as_str())
                {
                    return Err(stale_baseline());
                }
                let proposal = store
                    .get("optimizations", &format!("{}-proposal", change_id))?
                    .ok_or_else(|| operation_error(ErrorCode::NotFound, "Proposal not found"))?;
                if get_string_field(&proposal.fields, "project_id").as_deref() != Some(project_id) {
                    return Err(operation_error(ErrorCode::NotFound, "Proposal not found"));
                }
                let verification = get_string_field(&proposal.fields, "verification")
                    .as_deref()
                    .and_then(RollbackVerification::from_str)
                    .ok_or_else(|| {
                        operation_error(
                            ErrorCode::InvalidInput,
                            "Rollback verification missing or invalid",
                        )
                    })?;
                let reason = get_string_field(&proposal.fields, "reason")
                    .as_deref()
                    .and_then(OptimizationReason::from_str);
                return Ok(ChangeStatus {
                    schema_version: 1,
                    id: change_id.to_string(),
                    status: OptimizationStatus::RolledBack,
                    reason,
                    evidence_refs: vec![],
                    next_action: None,
                    verification: Some(verification),
                });
            }
            if active
                .as_ref()
                .and_then(|record| get_string_field(&record.fields, "artifact_id"))
                .as_deref()
                != Some(candidate.as_str())
            {
                return Err(stale_baseline());
            }
            Err(operation_error(
                ErrorCode::Unsupported,
                "Atomic rollback is unavailable",
            ))
        }
        OptimizationOp::Status { .. } => {
            let proposal_id = format!("{}-proposal", change_id);
            let proposal = store
                .get("optimizations", &proposal_id)?
                .ok_or_else(|| operation_error(ErrorCode::NotFound, "Proposal not found"))?;
            if get_string_field(&proposal.fields, "project_id").as_deref() != Some(project_id) {
                return Err(operation_error(ErrorCode::NotFound, "Proposal not found"));
            }
            let status = get_string_field(&proposal.fields, "status")
                .as_deref()
                .and_then(OptimizationStatus::from_str)
                .ok_or_else(|| {
                    operation_error(
                        ErrorCode::InvalidInput,
                        "Proposal status missing or invalid",
                    )
                })?;
            let reason = get_string_field(&proposal.fields, "reason")
                .as_deref()
                .and_then(OptimizationReason::from_str);
            let evidence_refs = get_array_field(&proposal.fields, "evidence")
                .map(|values| values.iter().filter_map(get_string_value).collect())
                .unwrap_or_default();
            let next_action = None;
            let verification = get_string_field(&proposal.fields, "verification")
                .as_deref()
                .and_then(RollbackVerification::from_str);

            Ok(ChangeStatus {
                schema_version: 1,
                id: change_id.to_string(),
                status,
                reason,
                evidence_refs,
                next_action,
                verification,
            })
        }
    }
}

pub fn reviewer_independent(
    reviewer: &str,
    proposer: &str,
    authors: &[String],
    reviewer_vendor: Option<&str>,
    author_vendors: &[Option<String>],
) -> bool {
    if reviewer == proposer {
        return false;
    }

    if authors.iter().any(|a| a == reviewer) {
        return false;
    }

    let Some(rv) = reviewer_vendor else {
        return false;
    };

    for av in author_vendors.iter().flatten() {
        if rv == av {
            return false;
        }
    }

    true
}

pub fn rollback_verification_minutes() -> u64 {
    30
}
