#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefDraft {
    pub project_id: String,
    pub task_id: String,
    pub request_id: String,
    pub scope_tags: Vec<String>,
    pub brief: Vec<u8>,
    pub constraints: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedBrief {
    pub artifact_id: String,
    pub sha256: String,
    pub included_rules: Vec<crate::review::feedback::RuleRef>,
    pub receipt_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRef {
    pub rule_id: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleLifecycle {
    PendingInclusion,
    Included,
}

mod rules;
pub(crate) use rules::finding_rule_changes;

pub fn link_finding_rule(
    finding: &crate::review::ledger::Finding,
    project_id: &str,
    scope_tags: &[String],
    tx: &dyn wefton_state_ports::store::StorePort,
) -> Result<crate::review::feedback::RuleRef, wefton_foundation::core_error::WeftonError> {
    let _guard = lock_feedback(tx, project_id)?;
    let mut findings = vec![finding.clone()];
    let changes = finding_rule_changes(&mut findings, project_id, scope_tags, None, tx)?;
    if !changes.is_empty() {
        tx.commit_batch(&changes)?;
    }
    Ok(RuleRef {
        rule_id: findings[0].rule_id.clone(),
        version: 1,
    })
}

pub fn seal_brief(
    input: &crate::review::feedback::BriefDraft,
    findings: &[crate::review::feedback::RuleRef],
    tx: &dyn wefton_state_ports::store::StorePort,
) -> Result<crate::review::feedback::SealedBrief, wefton_foundation::core_error::WeftonError> {
    use sha2::{Digest, Sha256};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::{AuditedChange, InsertRecord};

    let invalid = || {
        crate::review_record::support::refuse(
            ErrorCode::InvalidInput,
            "invalid brief or rule reference",
            "invalid_brief",
        )
    };
    if input.project_id.trim().is_empty()
        || input.task_id.trim().is_empty()
        || input.request_id.trim().is_empty()
    {
        return Err(invalid());
    }
    let _guard = lock_feedback(tx, &input.project_id)?;
    let hash = |data: &[u8]| {
        Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let identity = format!(
        "{}:{}{}:{}{}:{}",
        input.project_id.len(),
        input.project_id,
        input.task_id.len(),
        input.task_id,
        input.request_id.len(),
        input.request_id
    );
    let artifact_id = hash(identity.as_bytes());
    let receipt_id = artifact_id.clone();
    let brief_hash = JsonValue::String(hash(&input.brief));
    let constraints_hash = JsonValue::String(hash(&input.constraints));
    let mut scope = input.scope_tags.clone();
    scope.sort();
    let tags = JsonValue::Array(scope.into_iter().map(JsonValue::String).collect());
    if let Some(existing) = tx.get("review-sealed-briefs", &artifact_id)? {
        use crate::review_record::support::{as_object, as_u64};
        if existing.fields.get("brief_sha256") != Some(&brief_hash)
            || existing.fields.get("constraints_sha256") != Some(&constraints_hash)
            || existing.fields.get("scope_tags") != Some(&tags)
        {
            return Err(crate::review_record::support::refuse(
                ErrorCode::Conflict,
                "brief already sealed",
                "brief_already_sealed",
            ));
        }
        let integrity = || {
            crate::review_record::support::refuse(
                ErrorCode::IntegrityFailure,
                "sealed brief receipt is missing or invalid",
                "feedback_integrity",
            )
        };
        let receipt = tx
            .get("review-inclusion-receipts", &receipt_id)?
            .ok_or_else(integrity)?;
        if receipt.fields.get("artifact_id") != Some(&JsonValue::String(artifact_id.clone())) {
            return Err(integrity());
        }
        let Some(JsonValue::Array(refs)) = receipt.fields.get("rules") else {
            return Err(integrity());
        };
        let mut included_rules = Vec::with_capacity(refs.len());
        for item in refs {
            let fields = as_object(item).ok_or_else(integrity)?;
            let Some(JsonValue::String(rule_id)) = fields.get("rule_id") else {
                return Err(integrity());
            };
            included_rules.push(RuleRef {
                rule_id: rule_id.clone(),
                version: fields
                    .get("version")
                    .and_then(as_u64)
                    .ok_or_else(integrity)?,
            });
        }
        if findings.iter().any(|item| !included_rules.contains(item)) {
            return Err(invalid());
        }
        let Some(JsonValue::String(sha256)) = existing.fields.get("sha256") else {
            return Err(integrity());
        };
        return Ok(SealedBrief {
            artifact_id,
            sha256: sha256.clone(),
            included_rules,
            receipt_id,
        });
    }
    let mut rules = tx.list("review-feedback-rules", &|row| {
        matches!(row.fields.get("project_id"), Some(JsonValue::String(project)) if project == &input.project_id)
            && row.fields.get("active") == Some(&JsonValue::Bool(true))
    })?;
    rules.retain(|row| match row.fields.get("scope_tags") {
        Some(JsonValue::Array(tags)) => {
            input.scope_tags.is_empty()
                || tags.is_empty()
                || tags.iter().any(|tag| match tag {
                    JsonValue::String(tag) => input.scope_tags.contains(tag),
                    _ => false,
                })
        }
        _ => true,
    });
    rules.sort_by(|a, b| a.id.cmp(&b.id));
    let included_rules: Vec<RuleRef> = rules
        .iter()
        .map(|row| RuleRef {
            rule_id: row.id.clone(),
            version: 1,
        })
        .collect();
    if findings.iter().any(|item| !included_rules.contains(item)) {
        return Err(invalid());
    }
    let mut bytes = input.brief.clone();
    if !rules.is_empty() {
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(b"\nReview feedback:\n");
    }
    for row in &rules {
        let Some(JsonValue::String(text)) = row.fields.get("text") else {
            return Err(crate::review_record::support::refuse(
                ErrorCode::IntegrityFailure,
                "invalid feedback rule",
                "feedback_integrity",
            ));
        };
        bytes.extend_from_slice(format!("- [{} v1] {}\n", row.id, text).as_bytes());
    }
    let sha256 = hash(&bytes);
    let refs = JsonValue::Array(
        included_rules
            .iter()
            .map(|item| {
                JsonValue::Object(
                    [
                        ("rule_id".into(), JsonValue::String(item.rule_id.clone())),
                        (
                            "version".into(),
                            JsonValue::Number(JsonNumber::Unsigned(item.version)),
                        ),
                    ]
                    .into(),
                )
            })
            .collect(),
    );
    let hex = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let artifact = InsertRecord {
        id: artifact_id.clone(),
        fields: [
            (
                "project_id".into(),
                JsonValue::String(input.project_id.clone()),
            ),
            ("task_id".into(), JsonValue::String(input.task_id.clone())),
            (
                "request_id".into(),
                JsonValue::String(input.request_id.clone()),
            ),
            ("sha256".into(), JsonValue::String(sha256.clone())),
            ("scope_tags".into(), tags),
            ("brief_sha256".into(), brief_hash),
            ("constraints_sha256".into(), constraints_hash),
            ("bytes_hex".into(), JsonValue::String(hex)),
            (
                "constraints_hex".into(),
                JsonValue::String(
                    input
                        .constraints
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                ),
            ),
        ]
        .into(),
    };
    let receipt = InsertRecord {
        id: receipt_id.clone(),
        fields: [
            ("artifact_id".into(), JsonValue::String(artifact_id.clone())),
            ("rules".into(), refs),
        ]
        .into(),
    };
    let mut changes = vec![
        AuditedChange::Insert {
            collection: "review-sealed-briefs".into(),
            record: artifact,
        },
        AuditedChange::Insert {
            collection: "review-inclusion-receipts".into(),
            record: receipt,
        },
    ];
    for mut row in rules {
        row.fields.insert("included".into(), JsonValue::Bool(true));
        changes.push(AuditedChange::Replace {
            collection: "review-feedback-rules".into(),
            record: row,
        });
    }
    tx.commit_batch(&changes)?;
    Ok(SealedBrief {
        artifact_id,
        sha256,
        included_rules,
        receipt_id,
    })
}

fn lock_feedback(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<
    wefton_state_ports::store::project_lock::ProjectLock,
    wefton_foundation::core_error::WeftonError,
> {
    if project_id.trim().is_empty() || project_id.contains(['/', '\\']) {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "invalid feedback project",
            "invalid_project",
        ));
    }
    crate::review_assign::lifecycle::project_lock(store, project_id)
}

pub fn neutralize_embedded_directives(text: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let scrubbed = wefton_foundation::redact::scrub_secrets(text, &held);
    let parts: Vec<&str> = scrubbed.split('\n').collect();
    let mut out = String::new();
    for (index, raw_line) in parts.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        // Preserve CRLF pairs (contract: edge_initial_rule_text_preserves_crlf)
        // while escaping any bare `\r` (mid-line or at EOF) as `\x0d`.
        let has_next = index + 1 < parts.len();
        let (body, cr) = if has_next {
            match raw_line.strip_suffix('\r') {
                Some(stripped) => (stripped, true),
                None => (*raw_line, false),
            }
        } else {
            (*raw_line, false)
        };
        let line = wefton_contracts::outside_text::escape_control_chars_multiline(body);
        if wefton_contracts::outside_text::is_directive_or_fence_line(&line) {
            out.push('>');
            out.push(' ');
        }
        out.push_str(&line);
        if cr {
            out.push('\r');
        }
    }
    out
}

pub fn initial_rule_text(finding_id: &str, finding_text: &str, evidence_ref: &str) -> String {
    let finding_text = neutralize_embedded_directives(finding_text);
    neutralize_embedded_directives(&format!(
        "Check finding {finding_id}: {finding_text}; verify with {evidence_ref}"
    ))
}

pub fn rule_dedup_key(
    project_id: &str,
    scope_tags: &[String],
    root_cause_class: &str,
    finding_text: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use sha2::{Digest, Sha256};
    use unicode_normalization::UnicodeNormalization;

    let normalized: String = finding_text.replace("\r\n", "\n").nfc().collect();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let digest = Sha256::digest(normalized.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let frame = |value: &str| format!("{}:{value}", value.len());
    let mut tags = scope_tags.to_vec();
    tags.sort();
    let tag_payload = tags.iter().map(|tag| frame(tag)).collect::<String>();
    Ok(format!(
        "v1:{}{}{}{}",
        frame(project_id),
        frame(&tag_payload),
        frame(root_cause_class),
        frame(&digest)
    ))
}

pub fn awaiting_next_brief_days() -> u32 {
    7
}
