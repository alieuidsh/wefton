#[derive(Clone)]
pub struct IntakeCore {
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    pub(crate) _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
}

pub fn intake_core(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> crate::intake_core::IntakeCore {
    IntakeCore {
        _state,
        _agents,
        _held,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeCollection {
    Skills,
    McpServers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionAudit {
    Pending,
    Durable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeRecord {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub decision: wefton_feature_ports::intake::IntakeState,
    pub proposed_by: String,
    pub decided_by: Option<String>,
    pub decided_at: Option<std::time::SystemTime>,
    pub expires_at: std::time::SystemTime,
    pub created_at: std::time::SystemTime,
    pub updated_at: std::time::SystemTime,
    pub rationale: Option<String>,
    pub decision_event_id: Option<String>,
    pub decision_action: Option<String>,
    pub decision_audit: Option<crate::intake_core::DecisionAudit>,
}

pub fn intake_decision_bound_ms() -> u64 {
    5_000
}

pub fn require_decider(
    _core: &crate::intake_core::IntakeCore,
    _project_id: &str,
    _principal: &str,
    _action: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
    use wefton_policy_rules::rbac::{agent_id_of, parse_principal};

    if matches!(
        parse_principal(_principal),
        wefton_policy_rules::rbac::Principal::Invalid
    ) {
        return Err(wefton_error(
            ErrorCode::InvalidInput,
            "Invalid principal",
            &Default::default(),
            &_core._held,
        ));
    }
    // Intake waits for the leader like approvals do: a person, or the agent
    // that holds this project's live lease. A person passes without touching
    // the lease store.
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: _principal,
        leader_id: None,
    }) {
        return Ok(());
    }
    let holder = _core._agents.current_leader(_project_id)?;
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: _principal,
        leader_id: holder.as_deref(),
    }) {
        return Ok(());
    }
    let mut error =
        wefton_policy_rules::lead::leader_required(_action, Some(_project_id), holder.as_deref());
    if let Some(id) = agent_id_of(_principal) {
        error
            .details
            .insert("agentId".to_string(), JsonValue::String(id));
    }
    Err(wefton_foundation::core_error::wefton_error(
        error.code,
        &error.message,
        &error.details,
        &_core._held,
    ))
}

pub fn is_stale_pending(
    _record: &crate::intake_core::IntakeRecord,
    _retention_days: u32,
    _now: std::time::SystemTime,
) -> bool {
    _record.decision == wefton_feature_ports::intake::IntakeState::Pending
        && _record.expires_at <= _now
}

pub fn is_effective(_record: &crate::intake_core::IntakeRecord) -> bool {
    _record.decision == wefton_feature_ports::intake::IntakeState::Approved
        && _record.decision_audit == Some(DecisionAudit::Durable)
}

pub fn decide_intake(
    _core: &crate::intake_core::IntakeCore,
    _collection: crate::intake_core::IntakeCollection,
    _record_id: &str,
    _principal: &str,
    _decision: wefton_feature_ports::intake::IntakeState,
    _rationale: Option<&str>,
    _now: std::time::SystemTime,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    decide_intake_guarded(
        _core,
        _collection,
        _record_id,
        _principal,
        _decision,
        _rationale,
        _now,
        |_| Ok(()),
    )
}

/// Decide with a caller check that runs inside the project lock, after the
/// record is reloaded and before the decision lands: two concurrent
/// approvers cannot both pass it.
#[allow(clippy::too_many_arguments)]
pub fn decide_intake_guarded(
    _core: &crate::intake_core::IntakeCore,
    _collection: crate::intake_core::IntakeCollection,
    _record_id: &str,
    _principal: &str,
    _decision: wefton_feature_ports::intake::IntakeState,
    _rationale: Option<&str>,
    _now: std::time::SystemTime,
    _guard: impl FnOnce(
        &crate::intake_core::IntakeRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::intake::IntakeState as S;
    if !matches!(_decision, S::Approved | S::Denied) {
        return Err(error(
            _core,
            wefton_foundation::core_error::ErrorCode::InvalidInput,
        ));
    }
    check_rationale(_core, _rationale)?;
    let (collection, kind) = names(&_collection);
    let located = load(_core, collection, _record_id)?;
    with_project_lock(_core, &located.project_id, || {
        let current = load(_core, collection, _record_id)?;
        require_decider(
            _core,
            &current.project_id,
            _principal,
            &format!("{kind}.decide"),
        )?;
        if current.decision != S::Pending {
            if current.decision == _decision
                && current.decision_audit == Some(DecisionAudit::Pending)
            {
                return complete_decision_evidence_locked(_core, _collection.clone(), &current);
            }
            return Err(error(
                _core,
                wefton_foundation::core_error::ErrorCode::InvalidTransition,
            ));
        }
        if is_stale_pending(&current, 0, _now) {
            let expired = update_decision(
                _core,
                collection,
                &current,
                _principal,
                S::Expired,
                DecisionEvidence {
                    rationale: None,
                    action: None,
                },
                _now,
            )?;
            let mut data = std::collections::BTreeMap::new();
            data.insert(
                format!("{kind}Id"),
                wefton_foundation::core_error::JsonValue::String(expired.id.clone()),
            );
            data.insert(
                "name".into(),
                wefton_foundation::core_error::JsonValue::String(expired.name),
            );
            let event = wefton_state_ports::audit::sanitize_audit_event(
                _principal,
                &format!("{kind}.expire"),
                &wefton_foundation::core_error::JsonValue::String(format!(
                    "project:{}",
                    current.project_id
                )),
                &wefton_foundation::core_error::JsonValue::String(current.project_id.clone()),
                &wefton_foundation::core_error::JsonValue::Object(data),
                &_core._held,
            )?;
            _core._state.audit().append(&event, &mut |_| {})?;
            return Err(error(
                _core,
                wefton_foundation::core_error::ErrorCode::InvalidTransition,
            ));
        }
        _guard(&current)?;
        let decided = update_decision(
            _core,
            collection,
            &current,
            _principal,
            _decision.clone(),
            DecisionEvidence {
                rationale: _rationale,
                action: Some(&format!("{kind}.decide")),
            },
            _now,
        )?;
        complete_decision_evidence_locked(_core, _collection.clone(), &decided)
    })
}

pub fn revoke_intake(
    _core: &crate::intake_core::IntakeCore,
    _collection: crate::intake_core::IntakeCollection,
    _record_id: &str,
    _principal: &str,
    _rationale: Option<&str>,
    _now: std::time::SystemTime,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::intake::IntakeState as S;
    check_rationale(_core, _rationale)?;
    let (collection, kind) = names(&_collection);
    let located = load(_core, collection, _record_id)?;
    with_project_lock(_core, &located.project_id, || {
        let mut current = load(_core, collection, _record_id)?;
        require_decider(
            _core,
            &current.project_id,
            _principal,
            &format!("{kind}.revoke"),
        )?;
        if current.decision_audit == Some(DecisionAudit::Pending) {
            current = complete_decision_evidence_locked(_core, _collection.clone(), &current)?;
        }
        if current.decision != S::Approved {
            return Err(error(
                _core,
                wefton_foundation::core_error::ErrorCode::InvalidTransition,
            ));
        }
        let revoked = update_decision(
            _core,
            collection,
            &current,
            _principal,
            S::Revoked,
            DecisionEvidence {
                rationale: _rationale,
                action: Some(&format!("{kind}.revoke")),
            },
            _now,
        )?;
        complete_decision_evidence_locked(_core, _collection.clone(), &revoked)
    })
}

pub fn complete_decision_evidence(
    _core: &crate::intake_core::IntakeCore,
    _collection: crate::intake_core::IntakeCollection,
    _record: &crate::intake_core::IntakeRecord,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    if _record.decision_audit != Some(DecisionAudit::Pending) {
        return Ok(_record.clone());
    }
    let (collection, _) = names(&_collection);
    let located = load(_core, collection, &_record.id)?;
    with_project_lock(_core, &located.project_id, || {
        complete_decision_evidence_locked(_core, _collection, _record)
    })
}

fn complete_decision_evidence_locked(
    _core: &IntakeCore,
    _collection: IntakeCollection,
    _record: &IntakeRecord,
) -> Result<IntakeRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};

    if _record.decision_audit != Some(DecisionAudit::Pending) {
        return Ok(_record.clone());
    }
    let (collection, kind) = match _collection {
        IntakeCollection::Skills => ("skills", "skill"),
        IntakeCollection::McpServers => ("mcp-servers", "mcp"),
    };
    let store = _core._state.store();
    let current = store.get(collection, &_record.id)?.ok_or_else(|| {
        wefton_error(
            ErrorCode::NotFound,
            "Intake record not found",
            &Default::default(),
            &_core._held,
        )
    })?;
    let stored_record = decode(_core, &current)?;
    if stored_record.decision_audit == Some(DecisionAudit::Durable)
        && stored_record.decision_event_id == _record.decision_event_id
    {
        return Ok(stored_record);
    }
    if stored_record.decision_audit != Some(DecisionAudit::Pending)
        || stored_record.decision_event_id != _record.decision_event_id
    {
        return Err(error(_core, ErrorCode::Conflict));
    }
    let decision = match _record.decision {
        wefton_feature_ports::intake::IntakeState::Pending => "PENDING",
        wefton_feature_ports::intake::IntakeState::Approved => "APPROVED",
        wefton_feature_ports::intake::IntakeState::Denied => "DENIED",
        wefton_feature_ports::intake::IntakeState::Expired => "EXPIRED",
        wefton_feature_ports::intake::IntakeState::Revoked => "REVOKED",
    };
    let mut data = std::collections::BTreeMap::new();
    data.insert(format!("{kind}Id"), JsonValue::String(_record.id.clone()));
    data.insert("name".into(), JsonValue::String(_record.name.clone()));
    data.insert("decision".into(), JsonValue::String(decision.into()));
    data.insert(
        "decisionEventId".into(),
        _record
            .decision_event_id
            .clone()
            .map_or(JsonValue::Null, JsonValue::String),
    );
    if let Some(env_names) = current.fields.get("envNames") {
        data.insert("envNames".into(), env_names.clone());
    }
    let action = _record
        .decision_action
        .clone()
        .unwrap_or_else(|| format!("{kind}.decide"));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        _record.decided_by.as_deref().unwrap_or(""),
        &action,
        &JsonValue::String(format!("project:{}", _record.project_id)),
        &JsonValue::String(_record.project_id.clone()),
        &JsonValue::Object(data),
        &_core._held,
    )?;
    _core._state.audit().append(&event, &mut |_| {})?;
    store.update(
        collection,
        &_record.id,
        Some(current.version),
        &mut |draft| {
            draft
                .fields
                .insert("decisionAudit".into(), JsonValue::String("durable".into()));
            Ok(None)
        },
    )?;
    let mut result = _record.clone();
    result.decision_audit = Some(DecisionAudit::Durable);
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayResult {
    pub project_id: String,
    pub replayed: Vec<String>,
}

pub fn replay_intake(
    _core: &crate::intake_core::IntakeCore,
    _collection: crate::intake_core::IntakeCollection,
    _project_id: &str,
    _actor: &str,
) -> Result<crate::intake_core::ReplayResult, wefton_foundation::core_error::WeftonError> {
    let (collection, kind) = names(&_collection);
    with_project_lock(_core, _project_id, || {
        require_decider(_core, _project_id, _actor, &format!("{kind}.replay"))?;
        let records = _core._state.store().list(collection, &|r| {
            r.fields.get("projectId")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    _project_id.to_string(),
                ))
                && r.fields.get("decisionAudit")
                    == Some(&wefton_foundation::core_error::JsonValue::String(
                        "pending".into(),
                    ))
        })?;
        let mut replayed = Vec::new();
        for stored in records {
            let record = decode(_core, &stored)?;
            complete_decision_evidence_locked(_core, _collection.clone(), &record)?;
            replayed.push(record.id);
        }
        Ok(ReplayResult {
            project_id: _project_id.to_string(),
            replayed,
        })
    })
}

fn names(c: &IntakeCollection) -> (&'static str, &'static str) {
    match c {
        IntakeCollection::Skills => ("skills", "skill"),
        IntakeCollection::McpServers => ("mcp-servers", "mcp"),
    }
}

fn error(
    core: &IntakeCore,
    code: wefton_foundation::core_error::ErrorCode,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        "Intake operation failed",
        &Default::default(),
        &core._held,
    )
}

pub(crate) fn check_rationale(
    core: &IntakeCore,
    rationale: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(rationale) = rationale else {
        return Ok(());
    };
    if rationale.chars().count() > 2000 {
        return Err(error(
            core,
            wefton_foundation::core_error::ErrorCode::InvalidInput,
        ));
    }
    crate::intake_mcp::refuse_secret(core, rationale, "rationale")
}

fn with_project_lock<T>(
    core: &IntakeCore,
    project: &str,
    body: impl FnOnce() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    let path = std::path::PathBuf::from(format!("locks/project-{project}.lock"));
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::from_secs(30),
        stale_after: std::time::Duration::from_secs(10),
    };
    let lock = core._state.store().acquire_file_lock(&path, &options)?;
    let _project_order = wefton_state_ports::store::authority_reentry::enter_project();
    let result = body();
    lock.release()
        .map_err(|_| wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "project lock release failed".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("lock_release_failed".into()),
            )]
            .into_iter()
            .collect(),
        })?;
    result
}

fn load(
    core: &IntakeCore,
    collection: &str,
    id: &str,
) -> Result<IntakeRecord, wefton_foundation::core_error::WeftonError> {
    let record = core
        ._state
        .store()
        .get(collection, id)?
        .ok_or_else(|| error(core, wefton_foundation::core_error::ErrorCode::NotFound))?;
    decode(core, &record)
}

fn decode(
    core: &IntakeCore,
    record: &wefton_state_ports::store::StoredRecord,
) -> Result<IntakeRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::intake::IntakeState as S;
    use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
    let invalid = || error(core, ErrorCode::IntegrityFailure);
    let required = |key: &str| match record.fields.get(key) {
        Some(J::String(s)) => Ok(s.clone()),
        _ => Err(invalid()),
    };
    let optional = |key: &str| match record.fields.get(key) {
        Some(J::String(s)) => Ok(Some(s.clone())),
        None | Some(J::Null) => Ok(None),
        _ => Err(invalid()),
    };
    let time = |key: &str| parse_time(&required(key)?).ok_or_else(invalid);
    let optional_time = |key: &str| -> Result<_, wefton_foundation::core_error::WeftonError> {
        optional(key)?
            .map(|s| parse_time(&s).ok_or_else(invalid))
            .transpose()
    };
    let decision = match required("decision")?.as_str() {
        "PENDING" => S::Pending,
        "APPROVED" => S::Approved,
        "DENIED" => S::Denied,
        "EXPIRED" => S::Expired,
        "REVOKED" => S::Revoked,
        _ => return Err(invalid()),
    };
    let decision_audit = match optional("decisionAudit")?.as_deref() {
        None => None,
        Some("pending") => Some(DecisionAudit::Pending),
        Some("durable") => Some(DecisionAudit::Durable),
        _ => return Err(invalid()),
    };
    Ok(IntakeRecord {
        id: record.id.clone(),
        project_id: required("projectId")?,
        name: required("name")?,
        decision,
        proposed_by: required("proposedBy")?,
        decided_by: optional("decidedBy")?,
        decided_at: optional_time("decidedAt")?,
        expires_at: time("expiresAt")?,
        created_at: time("createdAt")?,
        updated_at: time("updatedAt")?,
        rationale: optional("rationale")?,
        decision_event_id: optional("decisionEventId")?,
        decision_action: optional("decisionAction")?,
        decision_audit,
    })
}

fn state_text(state: &wefton_feature_ports::intake::IntakeState) -> &'static str {
    use wefton_feature_ports::intake::IntakeState as S;
    match state {
        S::Pending => "PENDING",
        S::Approved => "APPROVED",
        S::Denied => "DENIED",
        S::Expired => "EXPIRED",
        S::Revoked => "REVOKED",
    }
}

struct DecisionEvidence<'a> {
    rationale: Option<&'a str>,
    action: Option<&'a str>,
}

fn update_decision(
    core: &IntakeCore,
    collection: &str,
    record: &IntakeRecord,
    principal: &str,
    state: wefton_feature_ports::intake::IntakeState,
    evidence: DecisionEvidence<'_>,
    now: std::time::SystemTime,
) -> Result<IntakeRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
    let store = core._state.store();
    let current = store
        .get(collection, &record.id)?
        .ok_or_else(|| error(core, ErrorCode::NotFound))?;
    if decode(core, &current)? != *record {
        return Err(error(core, ErrorCode::Conflict));
    }
    let stamp = format_time(now).ok_or_else(|| error(core, ErrorCode::InvalidInput))?;
    let event_id = if evidence.action.is_some() {
        Some(
            wefton_foundation::core_ids::opaque_id_text(&wefton_foundation::core_ids::new_id(
                "evt",
            )?)
            .to_string(),
        )
    } else {
        None
    };
    let updated = store.update(
        collection,
        &record.id,
        Some(current.version),
        &mut |draft| {
            draft
                .fields
                .insert("decision".into(), J::String(state_text(&state).into()));
            draft
                .fields
                .insert("decidedBy".into(), J::String(principal.into()));
            draft
                .fields
                .insert("decidedAt".into(), J::String(stamp.clone()));
            draft
                .fields
                .insert("updatedAt".into(), J::String(stamp.clone()));
            if let Some(note) = evidence.rationale {
                draft
                    .fields
                    .insert("rationale".into(), J::String(note.into()));
            }
            if let (Some(action), Some(id)) = (evidence.action, &event_id) {
                draft
                    .fields
                    .insert("decisionEventId".into(), J::String(id.clone()));
                draft
                    .fields
                    .insert("decisionAction".into(), J::String(action.into()));
                draft
                    .fields
                    .insert("decisionAudit".into(), J::String("pending".into()));
            }
            Ok(None)
        },
    )?;
    decode(core, &updated.value)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}
fn parse_time(s: &str) -> Option<std::time::SystemTime> {
    let b = s.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> {
        let x = &b[a..z];
        if !x.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(x).ok()?.parse().ok()
    };
    let (y, m, d, h, mi, sec, ms) = (
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
        num(20, 23)?,
    );
    if !(1..=12).contains(&m) || d < 1 || h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let days = days_from_civil(y, m, d);
    if days_from_civil(y + i64::from(m == 12), if m == 12 { 1 } else { m + 1 }, 1) <= days {
        return None;
    }
    let millis = ((days * 24 + h) * 60 * 60 + mi * 60 + sec) * 1000 + ms;
    if millis >= 0 {
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(millis as u64))
    } else {
        std::time::UNIX_EPOCH.checked_sub(std::time::Duration::from_millis(millis.unsigned_abs()))
    }
}
fn format_time(t: std::time::SystemTime) -> Option<String> {
    let millis: i64 = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_nanos().div_ceil(1_000_000)).ok()?,
    };
    let days = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + i64::from(m <= 2);
    if !(0..=9999).contains(&y) {
        return None;
    }
    Some(format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    ))
}

pub fn intake_collection_name(_collection: &crate::intake_core::IntakeCollection) -> &'static str {
    names(_collection).0
}

pub fn decode_intake_record(
    _core: &crate::intake_core::IntakeCore,
    _record: &wefton_state_ports::store::StoredRecord,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    decode(_core, _record)
}

pub fn format_intake_time(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _time: std::time::SystemTime,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    format_time(_time).ok_or_else(|| {
        wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "Intake operation failed",
            &Default::default(),
            _held,
        )
    })
}

pub fn insert_intake_record(
    _core: &crate::intake_core::IntakeCore,
    _collection: &crate::intake_core::IntakeCollection,
    _id: &str,
    _fields: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<crate::intake_core::IntakeRecord, wefton_foundation::core_error::WeftonError> {
    let (collection, _) = names(_collection);
    let stored = _core._state.store().insert(
        collection,
        &wefton_state_ports::store::InsertRecord {
            id: _id.to_string(),
            fields: _fields,
        },
    )?;
    decode(_core, &stored.value)
}
