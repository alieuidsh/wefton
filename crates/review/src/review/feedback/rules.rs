use super::{initial_rule_text, rule_dedup_key};

pub(crate) fn finding_rule_changes(
    findings: &mut [crate::review::ledger::Finding],
    project_id: &str,
    scope_tags: &[String],
    event_id: Option<&str>,
    tx: &dyn wefton_state_ports::store::StorePort,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, wefton_foundation::core_error::WeftonError>
{
    use sha2::{Digest, Sha256};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::store::{AuditedChange, InsertRecord, StoredRecord};

    let invalid = |field: &str| {
        crate::review_record::support::refuse(
            ErrorCode::InvalidInput,
            &format!(
                "Finding field `{field}` is missing or inconsistent / 審查意見欄位 `{field}` 缺漏或不一致"
            ),
            &format!("invalid_finding_{field}"),
        )
    };
    let integrity = || {
        crate::review_record::support::refuse(
            ErrorCode::IntegrityFailure,
            "invalid feedback rule",
            "feedback_integrity",
        )
    };
    if project_id.trim().is_empty() {
        return Err(invalid("project"));
    }
    let collection = "review-feedback-rules";
    let mut prepared = std::collections::BTreeMap::<String, (bool, StoredRecord)>::new();
    // Finding numbers are local to a signed review. Feedback rules use their
    // content identity so joining reviews never rewrites or drops a finding.
    for finding in findings {
        for (field, value) in [
            ("id", &finding.id),
            ("text", &finding.text),
            ("evidence_ref", &finding.evidence_ref),
        ] {
            if value.trim().is_empty() {
                return Err(invalid(field));
            }
        }
        let key = rule_dedup_key(
            project_id,
            scope_tags,
            &finding.root_cause_class,
            &finding.text,
        )?;
        let id = Sha256::digest(key.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if !finding.rule_id.is_empty() && finding.rule_id != id {
            return Err(invalid("rule_id"));
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = prepared.entry(id.clone()) {
            let existing = tx.get(collection, &id)?;
            let new = existing.is_none();
            let row = match existing {
                Some(row) => row,
                None => StoredRecord {
                    id: id.clone(),
                    version: 1,
                    fields: [
                        ("key".into(), JsonValue::String(key.clone())),
                        ("project_id".into(), JsonValue::String(project_id.into())),
                        (
                            "scope_tags".into(),
                            JsonValue::Array(
                                scope_tags.iter().cloned().map(JsonValue::String).collect(),
                            ),
                        ),
                        (
                            "text".into(),
                            JsonValue::String(initial_rule_text(
                                &finding.id,
                                &finding.text,
                                &finding.evidence_ref,
                            )),
                        ),
                        ("finding_ids".into(), JsonValue::Array(Vec::new())),
                        ("event_ids".into(), JsonValue::Array(Vec::new())),
                        ("support".into(), JsonValue::Array(Vec::new())),
                        ("active".into(), JsonValue::Bool(true)),
                        ("included".into(), JsonValue::Bool(false)),
                    ]
                    .into(),
                },
            };
            if row.fields.get("key") != Some(&JsonValue::String(key))
                || row.fields.get("active") != Some(&JsonValue::Bool(true))
            {
                return Err(integrity());
            }
            entry.insert((new, row));
        }
        let (_, row) = prepared.get_mut(&id).ok_or_else(integrity)?;
        record_support(row, &finding.id, event_id)?;
        finding.rule_id = id;
    }
    Ok(prepared
        .into_values()
        .map(|(new, row)| {
            if new {
                AuditedChange::Insert {
                    collection: collection.into(),
                    record: InsertRecord {
                        id: row.id,
                        fields: row.fields,
                    },
                }
            } else {
                AuditedChange::Replace {
                    collection: collection.into(),
                    record: row,
                }
            }
        })
        .collect())
}

fn record_support(
    row: &mut wefton_state_ports::store::StoredRecord,
    finding_id: &str,
    event_id: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let integrity = || {
        crate::review_record::support::refuse(
            ErrorCode::IntegrityFailure,
            "invalid feedback rule",
            "feedback_integrity",
        )
    };
    let Some(JsonValue::Array(ids)) = row.fields.get_mut("finding_ids") else {
        return Err(integrity());
    };
    let finding = JsonValue::String(finding_id.into());
    if !ids.contains(&finding) {
        ids.push(finding);
    }
    if let Some(event_id) = event_id {
        let Some(JsonValue::Array(ids)) = row.fields.get_mut("event_ids") else {
            return Err(integrity());
        };
        let event = JsonValue::String(event_id.into());
        if !ids.contains(&event) {
            ids.push(event);
        }
    }
    let Some(JsonValue::Array(support)) = row.fields.get_mut("support") else {
        return Err(integrity());
    };
    let reference = JsonValue::Object(
        [
            ("finding_id".into(), JsonValue::String(finding_id.into())),
            (
                "event_id".into(),
                event_id.map_or(JsonValue::Null, |value| JsonValue::String(value.into())),
            ),
        ]
        .into(),
    );
    if !support.contains(&reference) {
        support.push(reference);
        row.fields.insert("included".into(), JsonValue::Bool(false));
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/unit/feedback_rules.rs"]
mod tests;
