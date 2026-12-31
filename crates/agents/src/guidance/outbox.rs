use super::*;
use wefton_foundation::core_error::JsonNumber;
use wefton_state_ports::audit::{sanitize_audit_event, sanitized_audit_event_value};

fn invalid() -> WeftonError {
    err(
        ErrorCode::IntegrityFailure,
        "invalid guidance audit marker",
        "invalid_audit_marker",
    )
}

fn hex(id: &str) -> String {
    id.as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn pending(record: &StoredRecord) -> bool {
    !matches!(
        record.fields.get("pending_audit"),
        None | Some(JsonValue::Null)
    )
}

fn load(service: &GuidanceService, id: &str) -> Result<StoredRecord, WeftonError> {
    service._state.store().get(VERSIONS, id)?.ok_or_else(|| {
        err(
            ErrorCode::NotFound,
            "guidance version not found",
            "not_found",
        )
    })
}

fn lock(
    service: &GuidanceService,
    id: &str,
) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
    let name = format!("locks/guidance-audit-{}.lock", hex(id));
    service._state.store().acquire_file_lock(
        std::path::Path::new(&name),
        &wefton_state_ports::store::default_lock_options(),
    )
}

fn event_from_value(
    value: &JsonValue,
    key: &str,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let JsonValue::Object(fields) = value else {
        return Err(invalid());
    };
    if fields.len() != 5 {
        return Err(invalid());
    }
    let (
        Some(JsonValue::String(actor)),
        Some(JsonValue::String(action)),
        Some(scope),
        Some(correlation),
        Some(JsonValue::Object(data)),
    ) = (
        fields.get("actor"),
        fields.get("action"),
        fields.get("scope"),
        fields.get("correlationId"),
        fields.get("data"),
    )
    else {
        return Err(invalid());
    };
    if data.get("outboxKey") != Some(&jstr(key)) {
        return Err(invalid());
    }
    let clean = sanitize_audit_event(
        actor,
        action,
        scope,
        correlation,
        &JsonValue::Object(data.clone()),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    if sanitized_audit_event_value(&clean) != value {
        return Err(invalid());
    }
    Ok(clean)
}

fn marker(
    record: &StoredRecord,
) -> Result<Option<(String, u64, wefton_state_ports::audit::SanitizedAuditEvent)>, WeftonError> {
    let Some(value) = record.fields.get("pending_audit") else {
        return Ok(None);
    };
    if matches!(value, JsonValue::Null) {
        return Ok(None);
    }
    let JsonValue::Object(fields) = value else {
        return Err(invalid());
    };
    if fields.len() != 3 {
        return Err(invalid());
    }
    let (Some(JsonValue::String(key)), Some(JsonValue::Number(number)), Some(event)) = (
        fields.get("key"),
        fields.get("after_seq"),
        fields.get("event"),
    ) else {
        return Err(invalid());
    };
    let after = match number {
        JsonNumber::Unsigned(value) => *value,
        JsonNumber::Signed(value) if *value >= 0 => *value as u64,
        _ => return Err(invalid()),
    };
    let expected_prefix = format!("guidance.decision/{}/", hex(&record.id));
    let suffix = key.strip_prefix(&expected_prefix).ok_or_else(invalid)?;
    if suffix.parse::<u64>().ok().filter(|v| *v > 0).is_none() {
        return Err(invalid());
    }
    Ok(Some((key.clone(), after, event_from_value(event, key)?)))
}

fn relay_locked(service: &GuidanceService, id: &str) -> Result<(), WeftonError> {
    let port = service._state.store();
    let mut expected_key: Option<String> = None;
    loop {
        let record = load(service, id)?;
        let Some((key, after, event)) = marker(&record)? else {
            return Ok(());
        };
        if expected_key
            .as_ref()
            .is_some_and(|expected| expected != &key)
        {
            return Err(err(
                ErrorCode::Conflict,
                "guidance audit marker changed",
                "audit_marker_changed",
            ));
        }
        expected_key = Some(key.clone());
        let records = service._state.audit().read_since(after, &mut |_| {})?;
        let mut last = after;
        let mut found = None;
        for audit_record in &records {
            if last.checked_add(1) != Some(audit_record.seq) {
                return Err(err(
                    ErrorCode::IntegrityFailure,
                    "audit history is incomplete",
                    "audit_history_incomplete",
                ));
            }
            last = audit_record.seq;
            if matches!(&audit_record.data, JsonValue::Object(data) if data.get("outboxKey") == Some(&jstr(&key)))
            {
                found = Some(audit_record.seq);
            }
        }
        let tail = service._state.audit().read_tail(1, &mut |_| {})?;
        let tail_seq = tail.last().map_or(0, |record| record.seq);
        if tail_seq < after || tail_seq > last {
            return Err(err(
                ErrorCode::IntegrityFailure,
                "audit history is incomplete",
                "audit_history_incomplete",
            ));
        }
        let seq = if let Some(found) = found {
            found
        } else {
            service._state.audit().append(&event, &mut |_| {})?.seq
        };
        let result = port.update(VERSIONS, id, Some(record.version), &mut |current| {
            let Some((current_key, _, _)) = marker(current)? else {
                return Ok(None);
            };
            if current_key != key {
                return Err(err(
                    ErrorCode::Conflict,
                    "guidance audit marker changed",
                    "audit_marker_changed",
                ));
            }
            let mut ids = field_str_list(&current.fields, "audit_ids");
            ids.push(seq.to_string());
            current.fields.insert("audit_ids".to_string(), jarr(&ids));
            current
                .fields
                .insert("decision_audit".to_string(), jstr("durable"));
            current
                .fields
                .insert("pending_audit".to_string(), JsonValue::Null);
            Ok(Some(current.clone()))
        });
        match result {
            Ok(_) => return Ok(()),
            Err(error)
                if error.code == ErrorCode::Conflict
                    && field_str(&error.details, "reason").as_deref()
                        != Some("audit_marker_changed") =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn has_pending(record: &StoredRecord) -> bool {
    pending(record)
}

pub(super) fn relay(service: &GuidanceService, id: &str) -> Result<(), WeftonError> {
    let _guard = lock(service, id)?;
    relay_locked(service, id)
}

pub(super) fn decide(
    service: &GuidanceService,
    id: &str,
    principal: &str,
    decision: Option<GuidanceDecision>,
) -> Result<GuidanceVersion, WeftonError> {
    let _guard = lock(service, id)?;
    let initial = load(service, id)?;
    if pending(&initial) {
        relay_locked(service, id)?;
    }
    let record = load(service, id)?;
    let mut stored = stored_to_guidance(&record)?;
    let status = match decision {
        Some(GuidanceDecision::Approve) => GuidanceStatus::Approved,
        Some(GuidanceDecision::Deny) => GuidanceStatus::Denied,
        None => GuidanceStatus::Revoked,
    };
    if status != GuidanceStatus::Revoked && stored.version.status == status {
        return Ok(stored.version);
    }
    if (status == GuidanceStatus::Revoked && stored.version.status != GuidanceStatus::Approved)
        || (status != GuidanceStatus::Revoked && stored.version.status != GuidanceStatus::Pending)
    {
        return Err(err(
            ErrorCode::InvalidTransition,
            "guidance decision invalid",
            "invalid_transition",
        ));
    }
    let next = record.version.checked_add(1).ok_or_else(|| {
        err(
            ErrorCode::LimitExceeded,
            "guidance version overflow",
            "version_overflow",
        )
    })?;
    let tail = service._state.audit().read_tail(1, &mut |_| {})?;
    let after = tail.last().map_or(0, |r| r.seq);
    let key = format!("guidance.decision/{}/{next}", hex(id));
    let event_id = opaque_id_text(&new_id("evt")?).to_string();
    let action = if status == GuidanceStatus::Revoked {
        "guidance.revoke"
    } else {
        "guidance.decide"
    };
    let data = JsonValue::Object(BTreeMap::from([
        ("guidanceId".to_string(), jstr(id)),
        ("decisionEventId".to_string(), jstr(&event_id)),
        ("decision".to_string(), jstr(status_wire(&status))),
        ("outboxKey".to_string(), jstr(&key)),
    ]));
    let event = sanitize_audit_event(
        principal,
        action,
        &jstr(&format!("project:{}", stored.version.project_id)),
        &jstr(&stored.version.project_id),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let marker = JsonValue::Object(BTreeMap::from([
        ("key".to_string(), jstr(&key)),
        (
            "after_seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(after)),
        ),
        (
            "event".to_string(),
            sanitized_audit_event_value(&event).clone(),
        ),
    ]));
    stored.version.status = status;
    stored.version.decided_by = Some(principal.to_string());
    stored.decision_audit = DecisionAudit::Pending;
    stored.decision_event_id = Some(event_id);
    let fields = guidance_fields(&stored);
    service
        ._state
        .store()
        .update(VERSIONS, id, Some(record.version), &mut |current| {
            if pending(current) {
                return Err(err(
                    ErrorCode::Conflict,
                    "guidance audit pending",
                    "audit_pending",
                ));
            }
            current.fields.extend(fields.clone());
            current
                .fields
                .insert("pending_audit".to_string(), marker.clone());
            Ok(Some(current.clone()))
        })?;
    relay_locked(service, id)?;
    stored_to_guidance(&load(service, id)?).map(|stored| stored.version)
}
