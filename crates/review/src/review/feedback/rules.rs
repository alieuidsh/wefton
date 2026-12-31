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

    let invalid = || {
        crate::review_record::support::refuse(
            ErrorCode::InvalidInput,
            "finding, project and evidence are required",
            "invalid_finding",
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
        return Err(invalid());
    }
    let collection = "review-feedback-rules";
    let mut prepared = std::collections::BTreeMap::<String, (bool, StoredRecord)>::new();
    let mut finding_keys = std::collections::BTreeMap::<String, String>::new();
    for finding in findings {
        if finding.id.trim().is_empty()
            || finding.text.trim().is_empty()
            || finding.evidence_ref.trim().is_empty()
        {
            return Err(invalid());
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
            return Err(invalid());
        }
        if let Some(previous) = finding_keys.insert(finding.id.clone(), id.clone())
            && previous != id
        {
            return Err(invalid());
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
mod tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StoredRecord;

    #[test]
    fn new_event_for_same_finding_reopens_inclusion_once() {
        let mut row = StoredRecord {
            id: "rule".into(),
            version: 1,
            fields: [
                ("finding_ids".into(), JsonValue::Array(Vec::new())),
                ("event_ids".into(), JsonValue::Array(Vec::new())),
                ("support".into(), JsonValue::Array(Vec::new())),
                ("included".into(), JsonValue::Bool(false)),
            ]
            .into(),
        };
        record_support(&mut row, "finding-1", Some("event-a")).unwrap();
        row.fields.insert("included".into(), JsonValue::Bool(true));
        record_support(&mut row, "finding-1", Some("event-a")).unwrap();
        assert_eq!(row.fields.get("included"), Some(&JsonValue::Bool(true)));
        record_support(&mut row, "finding-1", Some("event-b")).unwrap();
        assert_eq!(row.fields.get("included"), Some(&JsonValue::Bool(false)));
        let Some(JsonValue::Array(support)) = row.fields.get("support") else {
            panic!("missing support")
        };
        assert_eq!(support.len(), 2);
        let Some(JsonValue::Array(ids)) = row.fields.get("finding_ids") else {
            panic!("missing findings")
        };
        assert_eq!(ids.len(), 1);
    }
}
