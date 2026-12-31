use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AllowOnce,
    AllowSession,
    Deny,
    DenySession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRecord {
    pub id: String,
    pub project_id: String,
    pub requested_by: String,
    pub action: String,
    pub scope: Option<String>,
    pub rationale: String,
    pub requires_human: bool,
    pub decision: crate::approval_rules::ApprovalStatus,
    pub decided_by: Option<String>,
    pub decided_at: Option<std::time::SystemTime>,
    pub created_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
    pub consumed_at: Option<std::time::SystemTime>,
    pub revoked_by: Option<String>,
    pub revoked_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalGateRequest {
    pub project_id: String,
    pub action: String,
    pub scope: Option<String>,
    pub actor: String,
    pub session_id: Option<String>,
    pub session_generation: Option<u64>,
    // No verified-authority field lives on this request. Verified
    // authority travels only as the `verified_leader` argument of
    // `evaluate_approval_gate`, supplied by a consumption entry that verified
    // the caller binding (bearer secret + registered live leader role +
    // claimed actor) against the store in the same call. Never copy caller
    // input into that argument.
    pub now: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGrant {
    pub approval_id: String,
    pub status: crate::approval_rules::ApprovalStatus,
    pub outcome: crate::approval_rules::ApprovalOutcome,
    pub project_id: String,
    pub action: String,
    pub scope: Option<String>,
    pub session_id: String,
    pub session_generation: u64,
}

pub fn evaluate_session_grant(
    grant: &crate::approval_rules::SessionGrant,
    records: &[crate::approval_rules::ApprovalRecord],
    request: &crate::approval_rules::ApprovalGateRequest,
) -> Result<crate::approval_rules::ApprovalRecord, wefton_foundation::core_error::WeftonError> {
    let action = normalize_action(&request.action)?;
    let bound = request
        .session_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty() && id == grant.session_id)
        && request.session_generation == Some(grant.session_generation);
    let live = matches!(grant.status, ApprovalStatus::Approved)
        && matches!(grant.outcome, ApprovalOutcome::AllowSession);
    let same_key = grant.project_id == request.project_id
        && grant.action == action
        && grant.scope == request.scope;
    let record = records.iter().find(|r| r.id == grant.approval_id);
    let usable = record.filter(|r| {
        matches!(r.decision, ApprovalStatus::Approved)
            && r.revoked_by.is_none()
            && r.revoked_at.is_none()
            && r.project_id == grant.project_id
            && r.action == grant.action
            && r.scope == grant.scope
            && r.expires_at > request.now
    });
    match usable {
        Some(r) if bound && live && same_key => Ok(clone_record(r)),
        _ => Err(approval_required(
            "a valid session grant is required for",
            &action,
            &request.scope,
        )),
    }
}

pub fn normalize_action(
    action: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let normalized = action.trim().to_lowercase();
    if normalized.is_empty() {
        let message = "action must be a non-empty string";
        return Err(error(ErrorCode::InvalidInput, message, BTreeMap::new()));
    }
    Ok(normalized)
}

pub fn normalize_outcome(value: Option<&str>) -> crate::approval_rules::ApprovalOutcome {
    match value {
        Some("allow-once") => ApprovalOutcome::AllowOnce,
        Some("allow-session") => ApprovalOutcome::AllowSession,
        Some("deny-session") => ApprovalOutcome::DenySession,
        _ => ApprovalOutcome::Deny,
    }
}

pub fn outcome_allows(outcome: crate::approval_rules::ApprovalOutcome) -> bool {
    matches!(
        outcome,
        ApprovalOutcome::AllowOnce | ApprovalOutcome::AllowSession
    )
}

pub fn is_human_decided(record: &crate::approval_rules::ApprovalRecord) -> bool {
    // Provenance, not a gate: a person decided. (A leader's decision is
    // recorded under its own agent id.) No live leader is known here, so
    // this arm answers exactly the person question through may_lead.
    record.decided_by.as_deref().is_some_and(|decider| {
        crate::lead::may_lead(&crate::lead::LeadProof {
            actor: decider,
            leader_id: None,
        })
    })
}

pub fn usable_approvals(
    records: &[crate::approval_rules::ApprovalRecord],
    request: &crate::approval_rules::ApprovalGateRequest,
) -> Vec<crate::approval_rules::ApprovalRecord> {
    let Ok(action) = normalize_action(&request.action) else {
        return Vec::new();
    };
    records
        .iter()
        .filter(|r| {
            r.project_id == request.project_id
                && r.action == action
                && r.scope == request.scope
                && matches!(r.decision, ApprovalStatus::Approved)
                && r.consumed_at.is_none()
                && r.expires_at > request.now
        })
        .map(clone_record)
        .collect()
}

pub fn evaluate_approval_gate(
    records: &[crate::approval_rules::ApprovalRecord],
    request: &crate::approval_rules::ApprovalGateRequest,
    accept: Option<&dyn Fn(&crate::approval_rules::ApprovalRecord) -> bool>,
    verified_leader: Option<&str>,
) -> Result<crate::approval_rules::ApprovalRecord, wefton_foundation::core_error::WeftonError> {
    let principal = crate::rbac::parse_principal(&request.actor);
    if matches!(principal, crate::rbac::Principal::Invalid) {
        let details = BTreeMap::from([("actor".to_string(), text(&request.actor))]);
        let message = "actor must be human:<name> or agent:<id>";
        return Err(error(ErrorCode::InvalidInput, message, details));
    }
    let action = normalize_action(&request.action)?;
    // An agent passes the principal check only when the caller
    // names it as verified in `verified_leader`. That argument is produced by
    // the consumption entry from a verified caller binding, never read out of
    // the request. Legacy human actors still pass here until AUTH-07.
    let bound_leader = matches!(
        &principal,
        crate::rbac::Principal::Agent(id) if Some(id.as_str()) == verified_leader
    );
    if action != "network_egress"
        && matches!(principal, crate::rbac::Principal::Agent(_))
        && !bound_leader
    {
        return Err(crate::lead::leader_required(
            &action,
            Some(&request.project_id),
            verified_leader,
        ));
    }
    if request.project_id.is_empty() {
        let message = "projectId must be a non-empty string";
        return Err(error(ErrorCode::InvalidInput, message, BTreeMap::new()));
    }
    let lead = "an approved, unused approval is required for";
    usable_approvals(records, request)
        .into_iter()
        .find(|r| accept.is_none_or(|admit| admit(r)))
        .ok_or_else(|| approval_required(lead, &action, &request.scope))
}

fn error(code: ErrorCode, message: &str, details: BTreeMap<String, JsonValue>) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::core_error::wefton_error(code, message, &details, &held)
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn approval_required(lead: &str, action: &str, scope: &Option<String>) -> WeftonError {
    let scope = scope.as_deref().map_or(JsonValue::Null, text);
    let details = BTreeMap::from([
        ("action".to_string(), text(action)),
        ("scope".to_string(), scope),
    ]);
    let message = format!("{lead} {action}");
    error(ErrorCode::ApprovalRequired, &message, details)
}

fn clone_status(status: &ApprovalStatus) -> ApprovalStatus {
    match status {
        ApprovalStatus::Pending => ApprovalStatus::Pending,
        ApprovalStatus::Approved => ApprovalStatus::Approved,
        ApprovalStatus::Denied => ApprovalStatus::Denied,
        ApprovalStatus::Expired => ApprovalStatus::Expired,
        ApprovalStatus::Revoked => ApprovalStatus::Revoked,
    }
}

fn clone_record(r: &ApprovalRecord) -> ApprovalRecord {
    ApprovalRecord {
        id: r.id.clone(),
        project_id: r.project_id.clone(),
        requested_by: r.requested_by.clone(),
        action: r.action.clone(),
        scope: r.scope.clone(),
        rationale: r.rationale.clone(),
        requires_human: r.requires_human,
        decision: clone_status(&r.decision),
        decided_by: r.decided_by.clone(),
        decided_at: r.decided_at,
        created_at: r.created_at,
        expires_at: r.expires_at,
        consumed_at: r.consumed_at,
        revoked_by: r.revoked_by.clone(),
        revoked_at: r.revoked_at,
    }
}
