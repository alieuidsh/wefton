//! Migration of legacy review mode on reads of machine project records.

use crate::store::{AuditObligation, AuditedChange, StatePorts, StoredRecord};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
type Fields = BTreeMap<String, JsonValue>;
const PROJECTS: &str = "projects";
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}
fn one(k: &str, v: JsonValue) -> Fields {
    Fields::from([(k.into(), v)])
}
fn refuse(code: ErrorCode, message: &str, details: Fields) -> WeftonError {
    wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}
fn policy_of(row: &StoredRecord) -> Fields {
    match row.fields.get("policy") {
        Some(JsonValue::Object(p)) => p.clone(),
        _ => Fields::new(),
    }
}
fn replace_policy(row: &mut StoredRecord, policy: Fields) -> Result<(), WeftonError> {
    match row.fields.get("policyRevision") {
        None => (),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n <= row.version => (),
        _ => {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "project policy is malformed / 專案政策格式錯誤",
                one("reason", text("project_malformed")),
            ));
        }
    }
    let revision = row.version.checked_add(1).ok_or_else(|| {
        refuse(
            ErrorCode::IntegrityFailure,
            "project policy is malformed / 專案政策格式錯誤",
            one("reason", text("project_malformed")),
        )
    })?;
    row.fields
        .insert("policy".into(), JsonValue::Object(policy));
    row.fields.insert(
        "policyRevision".into(),
        JsonValue::Number(JsonNumber::Unsigned(revision)),
    );
    Ok(())
}
fn commit(
    state: &dyn StatePorts,
    row: StoredRecord,
    actor: &str,
    action: &str,
    mut data: Fields,
) -> Result<(), WeftonError> {
    let label = format!("review-mode:{}:{}:{}", row.id, row.version, action);
    let hex: String = label
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let key = format!("audit.obligation/{hex}");
    data.insert("outboxKey".into(), text(&key));
    let event = crate::audit::sanitize_audit_event(
        actor,
        action,
        &text(&format!("project:{}", row.id)),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.store().commit_audited_at_head(
        &[AuditedChange::Replace {
            collection: PROJECTS.into(),
            record: row,
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}

/// Move the former limits mode when a reader accesses a project record.
pub fn migrate_review_mode(
    state: &dyn StatePorts,
    record: StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    let legacy = |row: &StoredRecord| {
        let policy = policy_of(row);
        match policy.get("limits") {
            Some(JsonValue::Object(limits)) => match limits.get("review") {
                Some(JsonValue::Object(review)) => review.get("mode").cloned(),
                _ => None,
            },
            _ => None,
        }
    };
    if legacy(&record).is_none() {
        return Ok(record);
    }
    let options = crate::store::LockOptions {
        timeout: std::time::Duration::from_secs(30),
        stale_after: std::time::Duration::from_secs(10),
    };
    crate::store::authority_reentry::with_authority_lock(state.store(), &options, || {
        let current = state.store().get(PROJECTS, &record.id)?.ok_or_else(|| {
            refuse(
                ErrorCode::NotFound,
                "project not found / 找不到專案",
                one("reason", text("project_not_found")),
            )
        })?;
        if legacy(&current).is_none() {
            return Ok(current);
        }
        let mut updated = current.clone();
        let mut policy = policy_of(&updated);
        if policy
            .get("review")
            .is_some_and(|value| !matches!(value, JsonValue::Object(_)))
        {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "project review policy is malformed / 專案審查政策格式錯誤",
                one("reason", text("project_malformed")),
            ));
        }
        let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
            return Ok(current);
        };
        let Some(JsonValue::Object(review)) = limits.get_mut("review") else {
            return Ok(current);
        };
        let Some(mode) = review.remove("mode") else {
            return Ok(current);
        };
        if review.is_empty() {
            limits.remove("review");
        }
        let target = policy
            .entry("review".into())
            .or_insert_with(|| JsonValue::Object(Fields::new()));
        if let JsonValue::Object(review) = target {
            review.entry("mode".into()).or_insert(mode);
        }
        let mut in_memory = current.clone();
        in_memory
            .fields
            .insert("policy".into(), JsonValue::Object(policy.clone()));
        replace_policy(&mut updated, policy)?;
        match commit(
            state,
            updated,
            "system:review-mode-migration",
            "policy.review_mode_migrated",
            Fields::new(),
        ) {
            Ok(()) => {}
            Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
                return Ok(in_memory);
            }
            Err(error) => return Err(error),
        }
        state.store().get(PROJECTS, &record.id)?.ok_or_else(|| {
            refuse(
                ErrorCode::NotFound,
                "project not found / 找不到專案",
                one("reason", text("project_not_found")),
            )
        })
    })
}
