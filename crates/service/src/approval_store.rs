#[derive(Clone)]
pub struct ApprovalStore {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
}

pub fn approval_store(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> crate::approval_store::ApprovalStore {
    ApprovalStore { _state, _held }
}

pub fn default_approval_expiry_ms() -> u64 {
    86_400_000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub project_id: String,
    pub actor: String,
    pub action: String,
    pub scope: Option<String>,
    pub rationale: String,
    pub now: std::time::SystemTime,
    pub expires_in_ms: u64,
}

pub fn request_approval(
    _store: &crate::approval_store::ApprovalStore,
    _request: &crate::approval_store::ApprovalRequest,
) -> Result<
    wefton_policy_rules::approval_rules::ApprovalRecord,
    wefton_foundation::core_error::WeftonError,
> {
    if _request.project_id.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "projectId must be a non-empty string",
        ));
    }
    if _request.actor.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "actor must be a non-empty string",
        ));
    }
    let action = rules::normalize_action(&_request.action).map_err(|e| mask(_store, e))?;
    if _request.rationale.encode_utf16().count() > 2000 {
        return Err(err(
            _store,
            Code::InvalidInput,
            "rationale must be a string of at most 2000 characters",
        ));
    }
    if _request.expires_in_ms == 0 {
        return Err(err(
            _store,
            Code::InvalidInput,
            "expiresInMs must be a positive integer",
        ));
    }
    project(_store, &_request.project_id)?;
    let expires = _request
        .now
        .checked_add(Duration::from_millis(_request.expires_in_ms))
        .ok_or_else(|| err(_store, Code::InvalidInput, TIME_OUT_OF_RANGE))?;
    let id = wefton_foundation::core_ids::new_id("appr").map_err(|e| mask(_store, e))?;
    let record = Record {
        id: wefton_foundation::core_ids::opaque_id_text(&id).to_owned(),
        project_id: _request.project_id.clone(),
        requested_by: _request.actor.clone(),
        action: action.clone(),
        scope: _request.scope.clone(),
        rationale: _request.rationale.clone(),
        requires_human: human_action(&action),
        decision: Status::Pending,
        decided_by: None,
        decided_at: None,
        created_at: _request.now,
        expires_at: expires,
        consumed_at: None,
        revoked_by: None,
        revoked_at: None,
    };
    let fields = encode(_store, &record)?;
    let inserted = with_authority_write(_store, || {
        project_store(_store, &record.project_id)?.insert(
            "approvals",
            &InsertRecord {
                id: record.id.clone(),
                fields,
            },
        )
    })
    .map_err(|e| mask(_store, e))?
    .value;
    let mut data = event_data(&record);
    data.insert("requiresHuman".into(), Value::Bool(record.requires_human));
    data.insert(
        "expiresAt".into(),
        text(
            &stamp(record.expires_at)
                .ok_or_else(|| err(_store, Code::InvalidInput, "time out of range"))?,
        ),
    );
    if let Err(e) = audit(
        _store,
        &_request.actor,
        "approval.request",
        &record.project_id,
        data,
    ) {
        with_authority_write(_store, || {
            project_store(_store, &record.project_id)?.delete(
                "approvals",
                &record.id,
                Some(inserted.version),
            )
        })
        .map_err(|cleanup| mask(_store, cleanup))?;
        return Err(e);
    }
    Ok(record)
}

pub fn decide_approval(
    _store: &crate::approval_store::ApprovalStore,
    _approval_id: &str,
    _principal: &str,
    _decision: wefton_policy_rules::approval_rules::ApprovalStatus,
    _now: std::time::SystemTime,
) -> Result<
    wefton_policy_rules::approval_rules::ApprovalRecord,
    wefton_foundation::core_error::WeftonError,
> {
    // What waited for a person waits for the leader now: a person, or the
    // agent that holds the approval's project live lease. No role fallback:
    // a holder whose lease ran out renews it; anybody else is refused.
    {
        let holder = decide_holder(_store, _approval_id, _principal, _now)?;
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: _principal,
            leader_id: holder.as_deref(),
        }) {
            let project = approval_project(_store, _approval_id);
            let mut error = if lease_expired_for(_store, _approval_id, _principal, _now)? {
                wefton_policy_rules::lead::lease_expired(
                    "approval decide",
                    project.as_deref(),
                    _principal,
                )
            } else {
                wefton_policy_rules::lead::leader_required(
                    "approval decide",
                    project.as_deref(),
                    holder.as_deref(),
                )
            };
            error.details.insert(
                "approvalId".into(),
                wefton_foundation::core_error::JsonValue::String(_approval_id.to_owned()),
            );
            return Err(mask(_store, error));
        }
    }
    if !matches!(_decision, Status::Approved | Status::Denied) {
        return Err(err(
            _store,
            Code::InvalidInput,
            "decision must be APPROVED or DENIED",
        ));
    }
    let old = get(_store, _approval_id)?;
    let old = recover_before_change(_store, old)?;
    let mut record = decode(_store, &old)?;
    if record.decision != Status::Pending {
        return Err(err(
            _store,
            Code::InvalidTransition,
            &format!("approval already {}", status(&record.decision)),
        ));
    }
    let expired = _now > record.expires_at;
    record.decision = if expired { Status::Expired } else { _decision };
    if !expired {
        record.decided_by = Some(_principal.to_owned());
        record.decided_at = Some(_now);
    }
    let mut data = event_data(&record);
    data.insert("decision".into(), text(status(&record.decision)));
    if record.action == "network_egress" {
        data.insert("gate".into(), text("B2-egress"));
        data.insert("actor".into(), text(_principal));
    }
    save(_store, &old, &record, _principal, "approval.decide", data)?;
    if expired {
        return Err(err(
            _store,
            Code::ApprovalRequired,
            "approval expired; request a new one",
        ));
    }
    Ok(record)
}

pub fn revoke_approval(
    _store: &crate::approval_store::ApprovalStore,
    _approval_id: &str,
    _principal: &str,
    _now: std::time::SystemTime,
) -> Result<
    wefton_policy_rules::approval_rules::ApprovalRecord,
    wefton_foundation::core_error::WeftonError,
> {
    // Revoking waits for the leader like deciding does.
    {
        let holder = decide_holder(_store, _approval_id, _principal, _now)?;
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: _principal,
            leader_id: holder.as_deref(),
        }) {
            let project = approval_project(_store, _approval_id);
            let mut error = if lease_expired_for(_store, _approval_id, _principal, _now)? {
                wefton_policy_rules::lead::lease_expired(
                    "approval revoke",
                    project.as_deref(),
                    _principal,
                )
            } else {
                wefton_policy_rules::lead::leader_required(
                    "approval revoke",
                    project.as_deref(),
                    holder.as_deref(),
                )
            };
            error.details.insert(
                "approvalId".into(),
                wefton_foundation::core_error::JsonValue::String(_approval_id.to_owned()),
            );
            return Err(mask(_store, error));
        }
    }
    let old = get(_store, _approval_id)?;
    let old = recover_before_change(_store, old)?;
    let mut record = decode(_store, &old)?;
    if record.decision != Status::Approved || record.consumed_at.is_some() {
        return Err(wefton_foundation::core_error::wefton_error(
            Code::InvalidTransition,
            &format!(
                "only an approved, unconsumed approval can be revoked; this one is {}",
                status(&record.decision)
            ),
            &Map::from([("reason".into(), text("approval_not_revocable"))]),
            &_store._held,
        ));
    }
    record.decision = Status::Revoked;
    record.revoked_by = Some(_principal.to_owned());
    record.revoked_at = Some(_now);
    save(
        _store,
        &old,
        &record,
        _principal,
        "approval.revoke",
        event_data(&record),
    )?;
    Ok(record)
}

pub fn consume_approval(
    _store: &crate::approval_store::ApprovalStore,
    _request: &wefton_policy_rules::approval_rules::ApprovalGateRequest,
    _binding: Option<&CallerBinding>,
    _accept: Option<&dyn Fn(&wefton_policy_rules::approval_rules::ApprovalRecord) -> bool>,
) -> Result<
    wefton_policy_rules::approval_rules::ApprovalRecord,
    wefton_foundation::core_error::WeftonError,
> {
    consume_approval_bound(_store, _request, _binding, _accept, None)
}

/// Who consumes an approval for a gated action: the evidence of that
/// consumption is written with the consumption itself.
struct Consumption<'a> {
    actor: &'a str,
    bound_leader: Option<&'a str>,
}

fn consume_approval_bound(
    _store: &crate::approval_store::ApprovalStore,
    _request: &wefton_policy_rules::approval_rules::ApprovalGateRequest,
    _binding: Option<&CallerBinding>,
    _accept: Option<&dyn Fn(&wefton_policy_rules::approval_rules::ApprovalRecord) -> bool>,
    consumption: Option<&Consumption<'_>>,
) -> Result<
    wefton_policy_rules::approval_rules::ApprovalRecord,
    wefton_foundation::core_error::WeftonError,
> {
    let action = rules::normalize_action(&_request.action).map_err(|e| mask(_store, e))?;
    if action == "network_egress"
        && let Some(id) = wefton_policy_rules::rbac::agent_id_of(&_request.actor)
        && !live_leader(_store, &_request.project_id, &id)?
    {
        let holder = live_holder(_store, &_request.project_id, _request.now)?;
        return Err(mask(
            _store,
            wefton_policy_rules::lead::leader_required(
                &action,
                Some(&_request.project_id),
                holder.as_deref(),
            ),
        ));
    }
    // The request carries no verified authority, so verify the
    // caller binding here, at this public consumption entry, and hand only
    // the verified id to the gate. A forged agent actor, or a missing or
    // wrong binding, is refused with leader_required before any approval is
    // selected or consumed.
    let verified: Option<String> = match leader_action(&action) {
        true => match wefton_policy_rules::rbac::parse_principal(&_request.actor) {
            wefton_policy_rules::rbac::Principal::Agent(id) => {
                let probe = GatedActionRequest {
                    project_id: _request.project_id.clone(),
                    actor: _request.actor.clone(),
                    action: _request.action.clone(),
                    scope: _request.scope.clone(),
                    binding: _binding.cloned(),
                    now: _request.now,
                };
                Some(verify_leader_binding(_store, &probe, &action, &id)?)
            }
            _ => None,
        },
        false => None,
    };
    let rows = rows(_store, &_request.project_id)?;
    let mut remaining = Vec::new();
    for row in &rows {
        if pending(row) {
            if relay_approval_audit(_store, &row.id).is_err() {
                return Err(pending_error(_store, &_request.action, &_request.scope));
            }
            continue;
        }
        remaining.push(decode(_store, row)?);
    }
    loop {
        let selected =
            rules::evaluate_approval_gate(&remaining, _request, _accept, verified.as_deref())
                .map_err(|e| mask(_store, e))?;
        let old = rows
            .iter()
            .find(|r| r.id == selected.id)
            .ok_or_else(|| err(_store, Code::Conflict, "approval changed"))?;
        let mut record = selected;
        record.consumed_at = Some(_request.now);
        let lock = audit_lock(_store, &record.id)?;
        let committed = (|| -> Result<(bool, bool), WeftonError> {
            let current = match get(_store, &record.id) {
                Ok(current) => current,
                Err(e) if e.code == Code::NotFound => return Ok((false, false)),
                Err(e) => return Err(e),
            };
            if current.version != old.version || pending(&current) {
                return Ok((false, false));
            }
            let tail = _store
                ._state
                .audit()
                .read_tail(1, &mut |_| {})
                .map_err(|e| mask(_store, e))?;
            let after = tail.last().map_or(0, |r| r.seq);
            let version = old
                .version
                .checked_add(1)
                .ok_or_else(|| err(_store, Code::IntegrityFailure, "approval version overflow"))?;
            let key = format!("approval.consume/{}/{}", hex_id(&record.id), version);
            let mut data = event_data(&record);
            if record.action == "network_egress" {
                data.insert("gate".into(), text("B2-egress"));
                data.insert("actor".into(), text(&_request.actor));
            }
            data.insert("outboxKey".into(), text(&key));
            let event = wefton_state_ports::audit::sanitize_audit_event(
                &_request.actor,
                "approval.consume",
                &text(&format!("project:{}", record.project_id)),
                &Value::Null,
                &Value::Object(data),
                &_store._held,
            )
            .map_err(|e| mask(_store, e))?;
            let mut replacement = old.clone();
            replacement.fields.extend(encode(_store, &record)?);
            let atomic_key = format!("audit.obligation/{}", hex_id(&key));
            let mut atomic_data = event_data(&record);
            if record.action == "network_egress" {
                atomic_data.insert("gate".into(), text("B2-egress"));
                atomic_data.insert("actor".into(), text(&_request.actor));
            }
            atomic_data.insert("outboxKey".into(), text(&atomic_key));
            let atomic_event = wefton_state_ports::audit::sanitize_audit_event(
                &_request.actor,
                "approval.consume",
                &text(&format!("project:{}", record.project_id)),
                &Value::Null,
                &Value::Object(atomic_data),
                &_store._held,
            )
            .map_err(|e| mask(_store, e))?;
            // ONE transaction: the consumed approval, its action record,
            // their chain links and the head move, with the audit event.
            // A chain number another writer took is read again; any other
            // conflict still means this approval was not the one consumed.
            let obligation = wefton_state_ports::store::AuditObligation {
                key: atomic_key,
                after_seq: 0,
                event: atomic_event,
            };
            let mut chained = false;
            let mut unsupported = false;
            for _ in 0..wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES {
                let changes = match consumption {
                    Some(consumption) => consumption_changes(
                        _store,
                        project_store(_store, &record.project_id)?,
                        &record.project_id,
                        replacement.clone(),
                        consumption,
                    )?,
                    None => vec![wefton_state_ports::store::AuditedChange::Replace {
                        collection: "approvals".into(),
                        record: replacement.clone(),
                    }],
                };
                match project_store(_store, &record.project_id)?
                    .commit_audited_at_head(&changes, std::slice::from_ref(&obligation))
                {
                    Ok(_) => {
                        chained = true;
                        break;
                    }
                    Err(e) if e.code == Code::Unsupported => {
                        unsupported = true;
                        break;
                    }
                    Err(e) if wefton_state_ports::store::ledger_chain::chain_contended(&e) => {
                        continue;
                    }
                    Err(e) if matches!(e.code, Code::Conflict | Code::NotFound) => {
                        return Ok((false, false));
                    }
                    Err(e) => return Err(mask(_store, e)),
                }
            }
            if chained {
                return Ok((true, true));
            }
            if !unsupported {
                return Err(chain_contention(_store));
            }
            let event = wefton_state_ports::audit::sanitized_audit_event_value(&event).clone();
            if !matches!(&event, Value::Object(e) if matches!(e.get("data"), Some(Value::Object(d)) if d.get("outboxKey") == Some(&text(&key))))
            {
                return Err(err(
                    _store,
                    Code::IntegrityFailure,
                    "invalid approval audit key",
                ));
            }
            let mut fields = old.fields.clone();
            fields.extend(encode(_store, &record)?);
            fields.insert(
                "pending_audit".into(),
                Value::Object(Map::from([
                    ("key".into(), text(&key)),
                    (
                        "after_seq".into(),
                        Value::Number(wefton_foundation::core_error::JsonNumber::Unsigned(after)),
                    ),
                    ("event".into(), event),
                ])),
            );
            let result = project_store(_store, &record.project_id)?.update(
                "approvals",
                &old.id,
                Some(old.version),
                &mut |r| {
                    r.fields = fields.clone();
                    Ok(None)
                },
            );
            match result {
                Ok(_) => Ok((true, false)),
                Err(e) if matches!(e.code, Code::Conflict | Code::NotFound) => Ok((false, false)),
                Err(e) => Err(mask(_store, e)),
            }
        })();
        lock.release().map_err(|_| release_failed())?;
        let (committed, audited) = committed?;
        if committed {
            if !audited {
                relay_approval_audit(_store, &record.id)
                    .map_err(|_| pending_error(_store, &_request.action, &_request.scope))?;
                // A store without transactional audited commits took the
                // staged path above; the consumption evidence follows it
                // through the same chained changes.
                if let Some(consumption) = consumption {
                    record_consumption_staged(_store, &record.project_id, &record.id, consumption)?;
                }
            }
            return Ok(record);
        }
        remaining.retain(|r| r.id != record.id);
    }
}

pub fn restore_approval(
    _store: &crate::approval_store::ApprovalStore,
    _project_id: &str,
    _approval_id: &str,
    _actor: &str,
    _now: std::time::SystemTime,
) -> Result<
    Option<wefton_policy_rules::approval_rules::ApprovalRecord>,
    wefton_foundation::core_error::WeftonError,
> {
    if _project_id.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "projectId must be a non-empty string",
        ));
    }
    if _approval_id.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "approvalId must be a non-empty string",
        ));
    }
    if _actor.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "actor must be a non-empty string",
        ));
    }
    with_locked_project(_store, _project_id, || project(_store, _project_id))?;
    let Some(old) = project_store(_store, _project_id)?
        .get("approvals", _approval_id)
        .map_err(|e| mask(_store, e))?
    else {
        return Ok(None);
    };
    let old = recover_before_change(_store, old)?;
    with_authority_write(_store, || {
        with_locked_project(_store, _project_id, || {
            project(_store, _project_id)?;
            let mut record = decode(_store, &old)?;
            if record.project_id != _project_id
                || record.consumed_at.is_none()
                || record.expires_at <= _now
            {
                return Ok(None);
            }
            record.consumed_at = None;
            let mut data = event_data(&record);
            data.insert("reason".into(), text("session_not_opened"));
            match save_inner(
                _store,
                &old,
                &record,
                _actor,
                "approval.restore",
                data,
                false,
            ) {
                Ok(()) => Ok(Some(record)),
                Err((e, true)) if matches!(e.code, Code::Conflict | Code::NotFound) => Ok(None),
                Err((e, _)) => Err(e),
            }
        })
    })
}

pub fn list_approvals(
    _store: &crate::approval_store::ApprovalStore,
    _project_id: &str,
) -> Result<
    Vec<wefton_policy_rules::approval_rules::ApprovalRecord>,
    wefton_foundation::core_error::WeftonError,
> {
    project(_store, _project_id)?;
    let mut records: Vec<Record> = Vec::new();
    for row in rows(_store, _project_id)? {
        let row = recover_before_change(_store, row)?;
        records.push(decode(_store, &row)?);
    }
    records.sort_by_key(|r| r.created_at);
    Ok(records)
}

#[derive(Clone, PartialEq, Eq)]
pub struct CallerBinding {
    pub agent_id: String,
    pub secret: String,
}

impl std::fmt::Debug for CallerBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallerBinding")
            .field("agent_id", &self.agent_id)
            .field("secret", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatedActionRequest {
    pub project_id: String,
    pub actor: String,
    pub action: String,
    pub scope: Option<String>,
    // AUTH-01: the calling process binding set by the trusted construction
    // site (agent id + bearer secret). The caller-typed actor string alone is
    // never authority for the five leader-gated actions.
    pub binding: Option<CallerBinding>,
    pub now: std::time::SystemTime,
}

pub fn perform_gated_action<T>(
    _store: &crate::approval_store::ApprovalStore,
    _request: &crate::approval_store::GatedActionRequest,
    _run: &mut dyn FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    use wefton_policy_rules::rbac::{Principal, parse_principal};
    if _request.actor.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "actor must be a non-empty string",
        ));
    }
    if matches!(parse_principal(&_request.actor), Principal::Invalid) {
        return Err(err(
            _store,
            Code::InvalidInput,
            "actor must be human:<name> or agent:<id>",
        ));
    }
    let action = rules::normalize_action(&_request.action).map_err(|e| mask(_store, e))?;
    // AUTH-02: an agent actor on a leader-gated action must prove the leader
    // binding (bound id + secret + registered live leader role). The
    // caller-typed actor string alone is never authority. Legacy human actors
    // keep the old path in this slice; AUTH-07 removes that arm.
    let bound_leader: Option<String> = if leader_action(&action) {
        match parse_principal(&_request.actor) {
            Principal::Agent(id) => Some(verify_leader_binding(_store, _request, &action, &id)?),
            _ => None,
        }
    } else {
        None
    };
    with_locked_project(_store, &_request.project_id, || {
        project(_store, &_request.project_id)?;
        let gate = rules::ApprovalGateRequest {
            project_id: _request.project_id.clone(),
            action: action.clone(),
            scope: _request.scope.clone(),
            actor: _request.actor.clone(),
            session_id: None,
            session_generation: None,
            now: _request.now,
        };
        let approval = if human_action(&action) || action == "network_egress" {
            match consume_approval_bound(
                _store,
                &gate,
                _request.binding.as_ref(),
                None,
                Some(&Consumption {
                    actor: &_request.actor,
                    bound_leader: bound_leader.as_deref(),
                }),
            ) {
                Ok(r) => Some(r),
                Err(e) => {
                    let mut d = Map::new();
                    d.insert("outcome".into(), text("REFUSED"));
                    d.insert("action".into(), text(&action));
                    d.insert("scope".into(), opt_text(&_request.scope));
                    let _ = audit(
                        _store,
                        &_request.actor,
                        "action.execute",
                        &_request.project_id,
                        d,
                    );
                    return Err(e);
                }
            }
        } else {
            None
        };
        let result = _run();
        let mut data = Map::new();
        data.insert("action".into(), text(&action));
        data.insert("scope".into(), opt_text(&_request.scope));
        data.insert(
            "outcome".into(),
            text(if result.is_ok() { "OK" } else { "FAILED" }),
        );
        data.insert(
            "approvalId".into(),
            approval.as_ref().map_or(Value::Null, |r| text(&r.id)),
        );
        data.insert("approvalConsumed".into(), Value::Bool(approval.is_some()));
        if bound_leader.is_some() {
            data.insert("role".into(), text("leader"));
        }
        audit(
            _store,
            &_request.actor,
            "action.execute",
            &_request.project_id,
            data,
        )?;
        result.map_err(|e| mask(_store, e))
    })
}

const TIME_OUT_OF_RANGE: &str = "time out of range";
use std::collections::BTreeMap as Map;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode as Code, JsonValue as Value, WeftonError};
use wefton_policy_rules::approval_rules::{
    self as rules, ApprovalRecord as Record, ApprovalStatus as Status,
};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

fn err(s: &ApprovalStore, code: Code, message: &str) -> WeftonError {
    wefton_foundation::core_error::wefton_error(code, message, &Map::new(), &s._held)
}
fn chain_contention(s: &ApprovalStore) -> WeftonError {
    mask(s, WeftonError {
        code: Code::Conflict,
        message: "ledger chain is busy; check approval status before retrying / 帳本鏈結忙碌；重試前請確認核准狀態".into(),
        details: Map::from([("reason".into(), text("ledger_chain_contended"))]),
    })
}
fn mask(s: &ApprovalStore, e: WeftonError) -> WeftonError {
    wefton_foundation::core_error::wefton_error(e.code, &e.message, &e.details, &s._held)
}
fn text(s: &str) -> Value {
    Value::String(s.to_owned())
}
fn opt_text(s: &Option<String>) -> Value {
    s.as_deref().map_or(Value::Null, text)
}
fn human_action(a: &str) -> bool {
    matches!(
        a,
        "secrets_access"
            | "protected_branch_merge"
            | "production_deployment"
            | "destructive_migration"
            | "file_delete"
    )
}
fn leader_action(a: &str) -> bool {
    // AUTH-02: the same five actions in this slice. The gate above resolves
    // the caller binding to a role instead of trusting the actor prefix.
    human_action(a)
}
fn active_task_of(
    store: &dyn wefton_state_ports::store::StorePort,
    s: &ApprovalStore,
    project_id: &str,
    agent: &str,
) -> Result<Option<String>, WeftonError> {
    let agent_value = text(agent);
    let mut active: Vec<String> = store
        .list("tasks", &|_| true)
        .map_err(|e| mask(s, e))?
        .into_iter()
        .filter(|row| {
            row.fields.get("projectId") == Some(&text(project_id))
                && row.fields.get("assignee") == Some(&agent_value)
                && matches!(row.fields.get("state"), Some(Value::String(state)) if state == "ASSIGNED" || state == "IN_PROGRESS")
        })
        .map(|row| row.id)
        .collect();
    if active.len() == 1 {
        Ok(active.pop())
    } else {
        Ok(None)
    }
}

/// Everything one approval consumption writes, as one change set: the
/// consumed approval (stamped with the consuming run and verified leader),
/// the `action.execute` record naming the approval for that run and, when
/// the run is known, both rows' chain links and the head move. The caller
/// commits the set in a single transaction, so no stored state has a
/// consumed approval without its action record or its chain link. The run
/// ledger includes an approval only through such a record of its own run.
fn consumption_changes(
    s: &ApprovalStore,
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    mut approval: StoredRecord,
    consumption: &Consumption<'_>,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    use wefton_state_ports::store::ledger_chain as chain;
    let task = match consumption.bound_leader {
        Some(leader) => active_task_of(store, s, project_id, leader)?,
        None => match wefton_policy_rules::rbac::agent_id_of(consumption.actor) {
            Some(agent) => active_task_of(store, s, project_id, &agent)?,
            None => None,
        },
    };
    if let Some(task) = &task {
        approval.fields.insert("consumedTaskId".into(), text(task));
    }
    if let Some(leader) = consumption.bound_leader {
        approval
            .fields
            .insert("consumedBindingAgentId".into(), text(leader));
    }
    let approval_id = approval.id.clone();
    let action_id = format!("execute:{approval_id}");
    let mut action = Map::from([
        ("projectId".into(), text(project_id)),
        ("action".into(), text("action.execute")),
        ("approvalId".into(), text(&approval_id)),
        ("taskId".into(), task.as_deref().map_or(Value::Null, text)),
        ("actor".into(), text(consumption.actor)),
    ]);
    let Some(task) = task else {
        // No run to bind to: the pair is still written together, unchained.
        return Ok(vec![
            AuditedChange::Replace {
                collection: "approvals".into(),
                record: approval,
            },
            AuditedChange::Insert {
                collection: "action-audit".into(),
                record: InsertRecord {
                    id: action_id,
                    fields: action,
                },
            },
        ]);
    };
    let approval_hash = chain::chain_body_hash(&approval.fields).map_err(|e| mask(s, e))?;
    approval
        .fields
        .insert("ledgerBodyHash".into(), text(&approval_hash));
    let action_hash = chain::chain_body_hash(&action).map_err(|e| mask(s, e))?;
    action.insert("ledgerBodyHash".into(), text(&action_hash));
    let (links, _, _) = chain::chain_changes(
        store,
        &task,
        &[
            chain::ChainLink {
                kind: "approval",
                source_collection: "approvals",
                source_id: &approval_id,
                body_hash: &approval_hash,
            },
            chain::ChainLink {
                kind: "approval",
                source_collection: "action-audit",
                source_id: &action_id,
                body_hash: &action_hash,
            },
        ],
    )
    .map_err(|e| mask(s, e))?;
    let mut changes = vec![
        AuditedChange::Replace {
            collection: "approvals".into(),
            record: approval,
        },
        AuditedChange::Insert {
            collection: "action-audit".into(),
            record: InsertRecord {
                id: action_id,
                fields: action,
            },
        },
    ];
    changes.extend(links);
    Ok(changes)
}

/// The consumption evidence for a store that cannot commit an audited
/// transaction and therefore consumed through the staged path: the same
/// change set, committed as one batch where the store has batches and in
/// order otherwise. Verification fails closed on an interrupted sequence.
fn record_consumption_staged(
    s: &ApprovalStore,
    project_id: &str,
    approval_id: &str,
    consumption: &Consumption<'_>,
) -> Result<(), WeftonError> {
    let store = project_store(s, project_id)?;
    let Some(row) = store
        .get("approvals", approval_id)
        .map_err(|e| mask(s, e))?
    else {
        return Ok(());
    };
    for _ in 0..wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES {
        let changes = consumption_changes(s, store, project_id, row.clone(), consumption)?;
        match store.commit_batch(&changes) {
            Ok(_) => return Ok(()),
            Err(error) if error.code == Code::Unsupported => {
                return wefton_state_ports::store::ledger_chain::apply_chained_sequential(
                    store, &changes,
                )
                .map_err(|e| mask(s, e));
            }
            Err(error) if wefton_state_ports::store::ledger_chain::chain_contended(&error) => {
                continue;
            }
            Err(error) => return Err(mask(s, error)),
        }
    }
    Err(chain_contention(s))
}

fn resolve_agent_role(
    s: &ApprovalStore,
    project_id: &str,
    agent_id: &str,
) -> Result<Option<wefton_policy_rules::rbac::AgentRole>, WeftonError> {
    use wefton_policy_rules::rbac::AgentRole;
    let row = project_store(s, project_id)?
        .get("agents", agent_id)
        .map_err(|e| mask(s, e))?;
    let Some(row) = row else { return Ok(None) };
    if row.fields.get("projectId") != Some(&text(project_id)) {
        return Ok(None);
    }
    if !matches!(row.fields.get("status"), Some(Value::String(status)) if status == "IDLE" || status == "BUSY")
    {
        return Ok(None);
    }
    let role = match row.fields.get("role") {
        Some(Value::String(role)) if role == "leader" => AgentRole::Leader,
        Some(Value::String(role)) if role == "worker" => AgentRole::Worker,
        Some(Value::String(role)) if role == "reviewer" => AgentRole::Reviewer,
        Some(Value::String(role)) if role == "researcher" => AgentRole::Researcher,
        Some(Value::String(role)) if role == "dispatcher" => AgentRole::Dispatcher,
        Some(Value::String(role)) if role == "integrator" => AgentRole::Integrator,
        _ => return Ok(None),
    };
    Ok(Some(role))
}
fn binding_secret_matches(
    s: &ApprovalStore,
    project_id: &str,
    binding: &CallerBinding,
) -> Result<bool, WeftonError> {
    let row = project_store(s, project_id)?
        .get("leader_bindings", project_id)
        .map_err(|e| mask(s, e))?;
    let Some(row) = row else { return Ok(false) };
    let digest = wefton_foundation::sha256_hex::sha256_hex(binding.secret.as_bytes());
    Ok(row.fields.get("agentId") == Some(&text(&binding.agent_id))
        && row.fields.get("bindingHash") == Some(&text(&digest)))
}
fn role_labels(
    role: &Option<wefton_policy_rules::rbac::AgentRole>,
) -> (&'static str, &'static str) {
    use wefton_policy_rules::rbac::AgentRole;
    match role {
        Some(AgentRole::Leader) => ("leader", "負責人"),
        Some(AgentRole::Worker) => ("worker", "員工"),
        Some(AgentRole::Reviewer) => ("reviewer", "審查員"),
        Some(AgentRole::Researcher) => ("researcher", "研究員"),
        Some(AgentRole::Dispatcher) => ("dispatcher", "派工員"),
        Some(AgentRole::Integrator) => ("integrator", "整合者"),
        None => ("unknown", "未知"),
    }
}
fn verify_leader_binding(
    s: &ApprovalStore,
    request: &GatedActionRequest,
    action: &str,
    id: &str,
) -> Result<String, WeftonError> {
    use wefton_policy_rules::rbac::{AuthorityContext, is_top_authority};
    let role = match request.binding.as_ref() {
        Some(binding) if binding.agent_id == id => resolve_agent_role(s, &request.project_id, id)?,
        _ => None,
    };
    let context = AuthorityContext {
        bound_agent_id: id.to_owned(),
        role: role.clone(),
    };
    let secret_ok = match request.binding.as_ref() {
        Some(binding) if binding.agent_id == id => {
            binding_secret_matches(s, &request.project_id, binding)?
        }
        _ => false,
    };
    if secret_ok && is_top_authority(&context, &request.actor) {
        return Ok(id.to_owned());
    }
    let (role_en, role_zh) = role_labels(&role);
    let mut data = Map::new();
    data.insert("outcome".into(), text("REFUSED"));
    data.insert("action".into(), text(action));
    data.insert("scope".into(), opt_text(&request.scope));
    data.insert("actor".into(), text(&request.actor));
    data.insert("agentId".into(), text(id));
    data.insert("role".into(), text(role_en));
    data.insert("reason".into(), text("leader_required"));
    audit(
        s,
        &request.actor,
        "action.execute",
        &request.project_id,
        data,
    )?;
    let mut details = Map::new();
    details.insert("reason".into(), text("leader_required"));
    details.insert("action".into(), text(action));
    details.insert("role".into(), text(role_en));
    Err(wefton_foundation::core_error::wefton_error(
        Code::Forbidden,
        &format!(
            "{action} requires the leader role; agent {id} is {role_en} / {action} 需要負責人角色；agent {id} 的角色為{role_zh}"
        ),
        &details,
        &s._held,
    ))
}
pub fn issue_leader_binding(
    _store: &crate::approval_store::ApprovalStore,
    _project_id: &str,
    _leader_id: &str,
    _now: std::time::SystemTime,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_policy_rules::rbac::AgentRole;
    if _leader_id.is_empty() {
        return Err(err(
            _store,
            Code::InvalidInput,
            "agent id must be a non-empty string",
        ));
    }
    project(_store, _project_id)?;
    if resolve_agent_role(_store, _project_id, _leader_id)? != Some(AgentRole::Leader) {
        let mut details = Map::new();
        details.insert("reason".into(), text("leader_binding_not_leader"));
        return Err(wefton_foundation::core_error::wefton_error(
            Code::InvalidInput,
            "agent is not the live leader of the project",
            &details,
            &_store._held,
        ));
    }
    let secret = wefton_foundation::core_ids::opaque_id_text(
        &wefton_foundation::core_ids::new_id("lb").map_err(|e| mask(_store, e))?,
    )
    .to_owned();
    let issued = stamp(_now).ok_or_else(|| err(_store, Code::InvalidInput, "time out of range"))?;
    let digest = wefton_foundation::sha256_hex::sha256_hex(secret.as_bytes());
    let fields = Map::from([
        ("agentId".into(), text(_leader_id)),
        ("bindingHash".into(), text(&digest)),
        ("issuedAt".into(), text(&issued)),
    ]);
    with_authority_write(_store, || {
        let store = project_store(_store, _project_id)?;
        match store
            .get("leader_bindings", _project_id)
            .map_err(|e| mask(_store, e))?
        {
            Some(old) => {
                store
                    .update(
                        "leader_bindings",
                        _project_id,
                        Some(old.version),
                        &mut |r| {
                            r.fields = fields.clone();
                            Ok(None)
                        },
                    )
                    .map_err(|e| mask(_store, e))?;
            }
            None => {
                store
                    .insert(
                        "leader_bindings",
                        &InsertRecord {
                            id: _project_id.to_owned(),
                            fields: fields.clone(),
                        },
                    )
                    .map_err(|e| mask(_store, e))?;
            }
        }
        Ok(())
    })
    .map_err(|e| mask(_store, e))?;
    Ok(secret)
}
fn live_leader(s: &ApprovalStore, project_id: &str, id: &str) -> Result<bool, WeftonError> {
    let agent = project_store(s, project_id)?
        .get("agents", id)
        .map_err(|e| mask(s, e))?;
    Ok(agent.is_some_and(|row| {
        row.fields.get("role") == Some(&text("leader"))
            && matches!(row.fields.get("status"), Some(Value::String(status)) if status == "IDLE" || status == "BUSY")
            && row.fields.get("projectId") == Some(&text(project_id))
    }))
}
fn approval_project(s: &ApprovalStore, approval_id: &str) -> Option<String> {
    let row = get(s, approval_id).ok()?;
    decode(s, &row).ok().map(|approval| approval.project_id)
}
/// The live lease holder of the project, if a lease row names one that has
/// not expired at `now`. Text comparison: lease times are zero-padded UTC.
fn live_holder(
    s: &ApprovalStore,
    project_id: &str,
    now: SystemTime,
) -> Result<Option<String>, WeftonError> {
    let row = project_store(s, project_id)?
        .get("leases", project_id)
        .map_err(|e| mask(s, e))?;
    let Some(row) = row else { return Ok(None) };
    let (Some(Value::String(holder)), Some(Value::String(expires))) =
        (row.fields.get("leaderId"), row.fields.get("expiresAt"))
    else {
        return Ok(None);
    };
    let Some(now_text) = stamp(now) else {
        return Ok(None);
    };
    Ok((expires.as_str() > now_text.as_str()).then(|| holder.clone()))
}
/// Who may decide an approval as an agent: only the live lease holder of the
/// approval's project. No role fallback: a former holder whose lease ran out
/// renews it (`leader_lease_expired`); anybody else gets `leader_required`.
fn decide_holder(
    s: &ApprovalStore,
    approval_id: &str,
    principal: &str,
    now: SystemTime,
) -> Result<Option<String>, WeftonError> {
    if wefton_policy_rules::rbac::agent_id_of(principal).is_none() {
        return Ok(None);
    }
    let Some(project) = approval_project(s, approval_id) else {
        return Ok(None);
    };
    live_holder(s, &project, now)
}

/// Whether the principal is the lease row's holder with a lease that has run
/// out at `now`: renew, don't re-decide. A released or taken lease (no row,
/// or a row naming someone else) answers false: that is `leader_required`.
fn lease_expired_for(
    s: &ApprovalStore,
    approval_id: &str,
    principal: &str,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    let Some(id) = wefton_policy_rules::rbac::agent_id_of(principal) else {
        return Ok(false);
    };
    let Some(project) = approval_project(s, approval_id) else {
        return Ok(false);
    };
    let row = project_store(s, &project)?
        .get("leases", &project)
        .map_err(|e| mask(s, e))?;
    let Some(row) = row else { return Ok(false) };
    if row.fields.get("leaderId") != Some(&text(&id)) {
        return Ok(false);
    }
    let expired = match (row.fields.get("expiresAt"), stamp(now)) {
        (Some(Value::String(expires)), Some(now_text)) => expires.as_str() <= now_text.as_str(),
        // A holder row with no usable expiry is not a live lease.
        _ => true,
    };
    Ok(expired)
}
fn project(s: &ApprovalStore, id: &str) -> Result<(), WeftonError> {
    if id.is_empty() {
        return Err(err(s, Code::InvalidInput, "missing project"));
    }
    if s._state
        .store()
        .get("projects", id)
        .map_err(|e| mask(s, e))?
        .is_none()
    {
        return Err(err(s, Code::NotFound, "project not found"));
    }
    Ok(())
}
struct ApprovalProjectLock {
    _lock: Box<dyn wefton_state_ports::store::AdvisoryLock>,
    _order: wefton_state_ports::store::authority_reentry::ProjectLockGuard,
}

fn lock(s: &ApprovalStore, id: &str) -> Result<ApprovalProjectLock, WeftonError> {
    let path = format!("locks/project-{id}.lock");
    let options = wefton_state_ports::store::LockOptions {
        timeout: Duration::from_secs(30),
        stale_after: Duration::from_secs(10),
    };
    let lock = s
        ._state
        .store()
        .acquire_file_lock(std::path::Path::new(&path), &options)
        .map_err(|e| mask(s, e))?;
    let order = wefton_state_ports::store::authority_reentry::enter_project();
    Ok(ApprovalProjectLock {
        _lock: lock,
        _order: order,
    })
}
fn with_authority_write<T>(
    s: &ApprovalStore,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let options = wefton_state_ports::store::LockOptions {
        timeout: Duration::from_secs(30),
        stale_after: Duration::from_secs(10),
    };
    wefton_state_ports::store::authority_reentry::with_authority_lock(
        s._state.store(),
        &options,
        body,
    )
}

fn release_failed() -> WeftonError {
    WeftonError {
        code: Code::IoError,
        message: "approval lock release failed".into(),
        details: [("reason".into(), text("lock_release_failed"))]
            .into_iter()
            .collect(),
    }
}

fn with_locked_project<T>(
    s: &ApprovalStore,
    id: &str,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let lock = lock(s, id)?;
    let result = body();
    lock._lock.release().map_err(|_| release_failed())?;
    result
}
fn project_store<'a>(
    s: &'a ApprovalStore,
    project_id: &str,
) -> Result<&'a dyn wefton_state_ports::store::StorePort, WeftonError> {
    s._state.project_store(project_id).map_err(|e| mask(s, e))
}
fn get(s: &ApprovalStore, id: &str) -> Result<StoredRecord, WeftonError> {
    let projects = s
        ._state
        .store()
        .list("projects", &|_| true)
        .map_err(|e| mask(s, e))?;
    let mut found = None;
    for project in projects {
        let row = project_store(s, &project.id)?
            .get("approvals", id)
            .map_err(|e| mask(s, e))?;
        if let Some(row) = row.filter(|r| r.fields.get("projectId") == Some(&text(&project.id))) {
            if found.is_some() {
                return Err(err(
                    s,
                    Code::IntegrityFailure,
                    "duplicate approval identity",
                ));
            }
            found = Some(row);
        }
    }
    found.ok_or_else(|| err(s, Code::NotFound, "approval not found"))
}
fn rows(s: &ApprovalStore, id: &str) -> Result<Vec<StoredRecord>, WeftonError> {
    project_store(s, id)?
        .list("approvals", &|r| {
            r.fields.get("projectId") == Some(&text(id))
        })
        .map_err(|e| mask(s, e))
}
fn event_data(r: &Record) -> Map<String, Value> {
    Map::from([
        ("projectId".into(), text(&r.project_id)),
        ("approvalId".into(), text(&r.id)),
        ("action".into(), text(&r.action)),
        ("scope".into(), opt_text(&r.scope)),
    ])
}
fn audit(
    s: &ApprovalStore,
    actor: &str,
    action: &str,
    project: &str,
    data: Map<String, Value>,
) -> Result<(), WeftonError> {
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &text(&format!("project:{project}")),
        &Value::Null,
        &Value::Object(data),
        &s._held,
    )
    .map_err(|e| mask(s, e))?;
    s._state
        .audit()
        .append(&event, &mut |_| {})
        .map_err(|e| mask(s, e))?;
    Ok(())
}
fn save(
    s: &ApprovalStore,
    old: &StoredRecord,
    record: &Record,
    actor: &str,
    action: &str,
    data: Map<String, Value>,
) -> Result<(), WeftonError> {
    save_inner(s, old, record, actor, action, data, true).map_err(|(error, _)| error)
}

fn save_inner(
    s: &ApprovalStore,
    old: &StoredRecord,
    record: &Record,
    actor: &str,
    action: &str,
    data: Map<String, Value>,
    lock_authority: bool,
) -> Result<(), (WeftonError, bool)> {
    let encoded = encode(s, record).map_err(|e| (e, false))?;
    let mut fields = old.fields.clone();
    for key in ["consumedAt", "revokedAt", "revokedBy"] {
        fields.remove(key);
    }
    fields.extend(encoded);
    audit(s, actor, action, &record.project_id, data.clone()).map_err(|e| (e, false))?;
    let mut committed = false;
    let mut write = || {
        let result = project_store(s, &record.project_id)?.update(
            "approvals",
            &old.id,
            Some(old.version),
            &mut |r| {
                r.fields = fields.clone();
                Ok(None)
            },
        );
        committed = result.is_ok();
        result
    };
    let result = if lock_authority {
        with_authority_write(s, &mut write)
    } else {
        write()
    };
    if let Err(e) = result {
        if committed {
            return Err((mask(s, e), false));
        }
        let mut compensation = data;
        compensation.insert("outcome".into(), text("grant_failed"));
        compensation.insert(
            "reason".into(),
            text(&wefton_foundation::core_error::error_code_text(e.code)),
        );
        let _ = audit(s, actor, action, &record.project_id, compensation);
        return Err((mask(s, e), true));
    }
    Ok(())
}
fn pending(r: &StoredRecord) -> bool {
    !matches!(r.fields.get("pending_audit"), None | Some(Value::Null))
}
fn pending_error(s: &ApprovalStore, action: &str, scope: &Option<String>) -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        Code::ApprovalRequired,
        "approval audit pending",
        &Map::from([
            ("reason".into(), text("approval_audit_pending")),
            ("action".into(), text(action)),
            ("scope".into(), opt_text(scope)),
        ]),
        &s._held,
    )
}
fn recover_before_change(
    s: &ApprovalStore,
    old: StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    if !pending(&old) {
        return Ok(old);
    }
    let record = decode(s, &old)?;
    relay_approval_audit(s, &old.id)
        .map_err(|_| pending_error(s, &record.action, &record.scope))?;
    get(s, &old.id)
}
fn hex_id(id: &str) -> String {
    id.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}
fn audit_lock(
    s: &ApprovalStore,
    id: &str,
) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
    let path = format!("locks/approval-audit-{}.lock", hex_id(id));
    let options = wefton_state_ports::store::LockOptions {
        timeout: Duration::from_secs(30),
        stale_after: Duration::from_secs(10),
    };
    s._state
        .store()
        .acquire_file_lock(std::path::Path::new(&path), &options)
        .map_err(|e| mask(s, e))
}
pub fn relay_approval_audit(
    _store: &crate::approval_store::ApprovalStore,
    _approval_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let s = _store;
    let id = _approval_id;
    let lock = audit_lock(s, id)?;
    let result = relay_approval_audit_locked(s, id);
    lock.release().map_err(|_| release_failed())?;
    result
}

fn relay_approval_audit_locked(s: &ApprovalStore, id: &str) -> Result<(), WeftonError> {
    let mut original_key: Option<String> = None;
    loop {
        let old = get(s, id)?;
        if !pending(&old) {
            return Ok(());
        }
        let bad = || err(s, Code::IntegrityFailure, "invalid approval audit marker");
        let Some(Value::Object(marker)) = old.fields.get("pending_audit") else {
            return Err(bad());
        };
        if marker.len() != 3 {
            return Err(bad());
        }
        let Some(Value::String(key)) = marker.get("key") else {
            return Err(bad());
        };
        if original_key
            .as_ref()
            .is_some_and(|original| original != key)
        {
            return Err(bad());
        }
        original_key = Some(key.clone());
        let prefix = format!("approval.consume/{}/", hex_id(id));
        let Some(suffix) = key.strip_prefix(&prefix) else {
            return Err(bad());
        };
        let Ok(key_version) = suffix.parse::<u64>() else {
            return Err(bad());
        };
        if key_version == 0 || key_version > old.version || key_version.to_string() != suffix {
            return Err(bad());
        }
        let after = match marker.get("after_seq") {
            Some(Value::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
            Some(Value::Number(wefton_foundation::core_error::JsonNumber::Signed(n)))
                if *n >= 0 =>
            {
                *n as u64
            }
            _ => return Err(bad()),
        };
        let Some(Value::Object(fields)) = marker.get("event") else {
            return Err(bad());
        };
        if fields.len() != 5 {
            return Err(bad());
        }
        let (
            Some(Value::String(actor)),
            Some(Value::String(action)),
            Some(scope),
            Some(correlation),
            Some(Value::Object(data)),
        ) = (
            fields.get("actor"),
            fields.get("action"),
            fields.get("scope"),
            fields.get("correlationId"),
            fields.get("data"),
        )
        else {
            return Err(bad());
        };
        if data.get("outboxKey") != Some(&text(key)) {
            return Err(bad());
        }
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            action,
            scope,
            correlation,
            &Value::Object(data.clone()),
            &s._held,
        )
        .map_err(|e| mask(s, e))?;
        if wefton_state_ports::audit::sanitized_audit_event_value(&event)
            != &Value::Object(fields.clone())
        {
            return Err(bad());
        }
        let history = s
            ._state
            .audit()
            .read_since(after, &mut |_| {})
            .map_err(|e| mask(s, e))?;
        let mut previous = after;
        for record in &history {
            if record.seq != previous.checked_add(1).ok_or_else(bad)? {
                return Err(bad());
            }
            previous = record.seq;
        }
        let tail = s
            ._state
            .audit()
            .read_tail(1, &mut |_| {})
            .map_err(|e| mask(s, e))?;
        if tail.last().map_or(0, |r| r.seq) > previous {
            return Err(bad());
        }
        if !history
            .iter()
            .any(|r| matches!(&r.data, Value::Object(d) if d.get("outboxKey") == Some(&text(key))))
        {
            s._state
                .audit()
                .append(&event, &mut |_| {})
                .map_err(|e| mask(s, e))?;
        }
        let result = project_store(s, &decode(s, &old)?.project_id)?.update(
            "approvals",
            id,
            Some(old.version),
            &mut |r| {
                if r.fields.get("pending_audit") != old.fields.get("pending_audit") {
                    return Err(bad());
                }
                r.fields.insert("pending_audit".into(), Value::Null);
                Ok(None)
            },
        );
        match result {
            Ok(_) => return Ok(()),
            Err(e) if e.code == Code::Conflict => continue,
            Err(e) => return Err(mask(s, e)),
        }
    }
}
fn status(s: &Status) -> &'static str {
    match s {
        Status::Pending => "PENDING",
        Status::Approved => "APPROVED",
        Status::Denied => "DENIED",
        Status::Expired => "EXPIRED",
        Status::Revoked => "REVOKED",
    }
}
fn encode(s: &ApprovalStore, r: &Record) -> Result<Map<String, Value>, WeftonError> {
    let mut f = Map::from([
        ("projectId".into(), text(&r.project_id)),
        ("requestedBy".into(), text(&r.requested_by)),
        ("action".into(), text(&r.action)),
        ("scope".into(), opt_text(&r.scope)),
        ("rationale".into(), text(&r.rationale)),
        ("requiresHuman".into(), Value::Bool(r.requires_human)),
        ("decision".into(), text(status(&r.decision))),
        ("decidedBy".into(), opt_text(&r.decided_by)),
        (
            "decidedAt".into(),
            match r.decided_at {
                Some(t) => {
                    text(&stamp(t).ok_or_else(|| err(s, Code::InvalidInput, "time out of range"))?)
                }
                None => Value::Null,
            },
        ),
        (
            "createdAt".into(),
            text(
                &stamp(r.created_at)
                    .ok_or_else(|| err(s, Code::InvalidInput, "time out of range"))?,
            ),
        ),
        (
            "expiresAt".into(),
            text(
                &stamp(r.expires_at)
                    .ok_or_else(|| err(s, Code::InvalidInput, "time out of range"))?,
            ),
        ),
    ]);
    for (key, time) in [("consumedAt", r.consumed_at), ("revokedAt", r.revoked_at)] {
        if let Some(t) = time {
            f.insert(
                key.into(),
                text(&stamp(t).ok_or_else(|| err(s, Code::InvalidInput, "time out of range"))?),
            );
        }
    }
    if let Some(ref who) = r.revoked_by {
        f.insert("revokedBy".into(), text(who));
    }
    Ok(f)
}
fn decode(s: &ApprovalStore, r: &StoredRecord) -> Result<Record, WeftonError> {
    let bad = || err(s, Code::IntegrityFailure, "invalid approval record");
    let required = |k: &str| match r.fields.get(k) {
        Some(Value::String(v)) => Ok(v.clone()),
        _ => Err(bad()),
    };
    let optional = |k: &str| match r.fields.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.clone())),
        _ => Err(bad()),
    };
    let time =
        |k: &str| -> Result<SystemTime, WeftonError> { parse_stamp(&required(k)?).ok_or_else(bad) };
    let opt_time = |k: &str| -> Result<Option<SystemTime>, WeftonError> {
        optional(k)?
            .map(|v| parse_stamp(&v).ok_or_else(bad))
            .transpose()
    };
    let decision = match required("decision")?.as_str() {
        "PENDING" => Status::Pending,
        "APPROVED" => Status::Approved,
        "DENIED" => Status::Denied,
        "EXPIRED" => Status::Expired,
        "REVOKED" => Status::Revoked,
        _ => return Err(bad()),
    };
    let requires_human = match r.fields.get("requiresHuman") {
        Some(Value::Bool(v)) => *v,
        _ => return Err(bad()),
    };
    Ok(Record {
        id: r.id.clone(),
        project_id: required("projectId")?,
        requested_by: required("requestedBy")?,
        action: required("action")?,
        scope: optional("scope")?,
        rationale: required("rationale")?,
        requires_human,
        decision,
        decided_by: optional("decidedBy")?,
        decided_at: opt_time("decidedAt")?,
        created_at: time("createdAt")?,
        expires_at: time("expiresAt")?,
        consumed_at: opt_time("consumedAt")?,
        revoked_by: optional("revokedBy")?,
        revoked_at: opt_time("revokedAt")?,
    })
}
fn stamp(t: SystemTime) -> Option<String> {
    let ms: i64 = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis().try_into().ok()?,
        Err(e) => {
            -(i64::try_from(e.duration().as_millis()).ok()?)
                - i64::from(e.duration().subsec_nanos() % 1_000_000 != 0)
        }
    };
    let days = ms.div_euclid(86_400_000);
    let dayms = ms.rem_euclid(86_400_000);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += i64::from(m <= 2);
    if !(0..=9999).contains(&y) {
        return None;
    }
    Some(format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        dayms / 3_600_000,
        dayms / 60_000 % 60,
        dayms / 1000 % 60,
        dayms % 1000
    ))
}
fn parse_stamp(v: &str) -> Option<SystemTime> {
    let b = v.as_bytes();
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
        let x = b.get(a..z)?;
        if !x.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(x).ok()?.parse().ok()
    };
    let (mut y, m, d, h, mi, sec, ms) = (
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
        num(20, 23)?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    y -= i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + d - 1 - 719468;
    let total = days * 86_400_000 + h * 3_600_000 + mi * 60_000 + sec * 1000 + ms;
    let t = if total >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_millis(total as u64))?
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_millis(total.unsigned_abs()))?
    };
    if stamp(t).as_deref() != Some(v) {
        return None;
    }
    Some(t)
}
