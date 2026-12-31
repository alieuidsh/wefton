use super::{WeftonService, effect_authorization_unavailable, effect_lock, session_run_owner};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord};

mod turn_counts;

const COLLECTION: &str = "effect-authorization";
const RECORD_ID: &str = "current";
const ACTION: &str = "effect_authorization.activate";
const GATE: &str = "B13";

fn activation_obligation(action: &str, revision: u64) -> String {
    let id = format!("{action}:{RECORD_ID}:{revision}");
    format!(
        "audit.obligation/{}",
        wefton_contracts::runtime_list::hex(id.as_bytes())
    )
}

/// The live lease holder of every project. Effect activation is
/// machine-global (no single project), so an agent that holds a live leader
/// lease in any project may activate. No role proof: the lease is the seat,
/// and a former holder whose lease ran out renews it instead.
fn live_holder_ids(service: &WeftonService) -> Vec<String> {
    let now_text = wefton_agents::lease_store::lease_time_text(service._clock.now());
    let Ok(projects) = service._state.store().list("projects", &|_| true) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for project in projects {
        let Ok(store) = service._state.project_store(&project.id) else {
            continue;
        };
        let Ok(Some(row)) = store.get("leases", &project.id) else {
            continue;
        };
        let (Some(JsonValue::String(holder)), Some(JsonValue::String(expires))) =
            (row.fields.get("leaderId"), row.fields.get("expiresAt"))
        else {
            continue;
        };
        if expires.as_str() > now_text.as_str() {
            ids.push(holder.clone());
        }
    }
    ids
}

pub fn activate_effect_authorization(
    service: &WeftonService,
    actor: &str,
    backend: Option<&str>,
) -> Result<u64, WeftonError> {
    if !wefton_policy_rules::lead::may_lead_any(actor, &live_holder_ids(service)) {
        return Err(wefton_policy_rules::lead::leader_required(
            ACTION, None, None,
        ));
    }
    let backend_value = backend.map_or(JsonValue::Null, |name| JsonValue::String(name.into()));
    effect_lock::with_lock(service, || {
        let store = service._state.store();
        let existing = store
            .get(COLLECTION, RECORD_ID)
            .map_err(|_| effect_authorization_unavailable())?;
        if let Some(existing) = existing {
            let revision = session_run_owner::revision(service)?;
            if let Some(pause) = wefton_state_ports::effects::suspension(store, &existing) {
                // Setup (including MCP or a leader re-running it) may initialize
                // the grant. Only the explicit person-only operation resumes it.
                return Err(pause.refusal());
            }
            let number = JsonValue::Number(JsonNumber::Unsigned(revision));
            let data: BTreeMap<String, JsonValue> = [
                ("gate".to_string(), JsonValue::String(GATE.into())),
                ("backend".to_string(), backend_value.clone()),
                ("outcome".to_string(), JsonValue::String("unchanged".into())),
                ("revisionBefore".to_string(), number.clone()),
                ("revisionAfter".to_string(), number),
            ]
            .into();
            let event = wefton_state_ports::audit::sanitize_audit_event(
                actor,
                ACTION,
                &JsonValue::Object(
                    [(
                        "collection".to_string(),
                        JsonValue::String(COLLECTION.into()),
                    )]
                    .into(),
                ),
                &JsonValue::Null,
                &JsonValue::Object(data),
                &wefton_foundation::redact::held_value_registry(),
            )?;
            service._state.audit().append(&event, &mut |_| {})?;
            return Ok(revision);
        }
        let fields: BTreeMap<String, JsonValue> = [
            (
                "authorizationRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("roleGrants".to_string(), JsonValue::Object(BTreeMap::new())),
        ]
        .into();
        let key = activation_obligation(ACTION, 1);
        let mut data = fields.clone();
        data.insert("outboxKey".into(), JsonValue::String(key.clone()));
        data.insert("gate".into(), JsonValue::String(GATE.into()));
        data.insert("backend".into(), backend_value.clone());
        data.insert("outcome".into(), JsonValue::String("activated".into()));
        data.insert("revisionBefore".into(), JsonValue::Null);
        data.insert(
            "revisionAfter".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        let scope = JsonValue::Object(
            [(
                "collection".to_string(),
                JsonValue::String(COLLECTION.to_string()),
            )]
            .into(),
        );
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            ACTION,
            &scope,
            &JsonValue::Null,
            &JsonValue::Object(data),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        store.commit_audited_at_head(
            &[AuditedChange::Insert {
                collection: COLLECTION.into(),
                record: InsertRecord {
                    id: RECORD_ID.into(),
                    fields,
                },
            }],
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        )?;
        session_run_owner::revision(service)
    })
}

/// Resume only a pre-existing grant. A mistyped data directory cannot
/// initialize a new machine or grant any new rights.
pub fn resume_effect_authorization(
    service: &WeftonService,
    actor: &str,
) -> Result<(), WeftonError> {
    if !wefton_policy_rules::lead::may_lead_any(actor, &[]) {
        return Err(wefton_policy_rules::lead::leader_required(
            ACTION, None, None,
        ));
    }
    effect_lock::with_lock(service, || {
        let store = service._state.store();
        let existing = store
            .get(COLLECTION, RECORD_ID)?
            .ok_or_else(effect_authorization_unavailable)?;
        if wefton_state_ports::effects::suspension(store, &existing).is_some() {
            let revision = session_run_owner::revision(service)?;
            change_activation(service, &existing, actor, revision, false)?;
        }
        Ok(())
    })
}

pub struct SuspensionReport {
    pub notice: wefton_state_ports::effects::Suspension,
    pub counts: Result<(usize, usize), WeftonError>,
}

/// Pause admission of new sandbox effects. An older authorization cannot
/// be replayed after a pause and resume because both advance its revision.
pub fn suspend_effect_authorization(
    service: &WeftonService,
    actor: &str,
) -> Result<Option<SuspensionReport>, WeftonError> {
    if !wefton_policy_rules::lead::may_lead_any(actor, &[]) {
        return Err(wefton_policy_rules::lead::leader_required(
            "effect_authorization.suspend",
            None,
            None,
        ));
    }
    effect_lock::with_lock(service, || {
        let store = service._state.store();
        let Some(existing) = store.get(COLLECTION, RECORD_ID)? else {
            return Ok(None);
        };
        let notice = match wefton_state_ports::effects::suspension(store, &existing) {
            Some(notice) => notice,
            None => {
                let revision = session_run_owner::revision(service)?;
                change_activation(service, &existing, actor, revision, true)?;
                wefton_state_ports::effects::current(store)?
                    .ok_or_else(effect_authorization_unavailable)?
            }
        };
        // A partial or unavailable project must never defeat a machine pause.
        Ok(Some(SuspensionReport {
            notice,
            counts: turn_counts::count(service),
        }))
    })
}

fn change_activation(
    service: &WeftonService,
    existing: &wefton_state_ports::store::StoredRecord,
    actor: &str,
    revision: u64,
    suspended: bool,
) -> Result<u64, WeftonError> {
    let next = revision
        .checked_add(1)
        .ok_or_else(effect_authorization_unavailable)?;
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let mut fields = existing.fields.clone();
    fields.insert("authorizationRevision".into(), number(next));
    fields.insert("suspended".into(), JsonValue::Bool(suspended));
    let now = service._clock.now();
    let action = if suspended {
        fields.insert(
            "suspendedAt".into(),
            JsonValue::String(wefton_agents::lease_store::lease_time_text(now)),
        );
        fields.insert("suspendedBy".into(), JsonValue::String(actor.into()));
        "effect_authorization.suspend"
    } else {
        fields.remove("suspendedAt");
        fields.remove("suspendedBy");
        let ms = now
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        fields.insert(
            "resumedAtMs".into(),
            number(u64::try_from(ms).unwrap_or(u64::MAX)),
        );
        ACTION
    };
    let scope =
        JsonValue::Object([("collection".into(), JsonValue::String(COLLECTION.into()))].into());
    let key = activation_obligation(action, next);
    let data = JsonValue::Object(
        [
            ("gate".into(), JsonValue::String(GATE.into())),
            ("outboxKey".into(), JsonValue::String(key.clone())),
            ("revisionBefore".into(), number(revision)),
            ("revisionAfter".into(), number(next)),
            ("suspended".into(), JsonValue::Bool(suspended)),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    service._state.store().commit_audited_at_head(
        &[AuditedChange::Replace {
            collection: COLLECTION.into(),
            record: wefton_state_ports::store::StoredRecord {
                id: RECORD_ID.into(),
                fields,
                version: existing.version,
            },
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(next)
}
