use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::review::ledger::{Diagnosis, Finding, FindingFault};

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid review findings".into(),
        details: [(
            "reason".into(),
            JsonValue::String("review_findings_invalid".into()),
        )]
        .into(),
    }
}

pub(super) fn read(path: Option<&str>, reviewer: &str) -> Result<Vec<Finding>, WeftonError> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let data = std::fs::read_to_string(path).map_err(|_| invalid())?;
    let input: serde_json::Value = serde_json::from_str(&data).map_err(|_| invalid())?;
    let items = input.as_array().ok_or_else(invalid)?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let obj = item.as_object().ok_or_else(invalid)?;
            let required = |name: &str| obj.get(name).and_then(|v| v.as_str()).ok_or_else(|| {
                WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: format!("Finding field `{name}` is required / 審查意見必須提供 `{name}` 欄位"),
                    details: [("reason".into(), JsonValue::String(format!("invalid_finding_{name}")))].into(),
                }
            });
            let class = required("class")?;
            let severity = required("severity")?;
            if !matches!(severity, "blocking" | "non-blocking") {
                return Err(invalid());
            }
            let fault = match required("fault")? {
                "brief" => FindingFault::Brief,
                "engineer" => FindingFault::Worker,
                "both" => FindingFault::Both,
                "none" => FindingFault::None,
                "unknown" => FindingFault::Unknown,
                _ => return Err(invalid()),
            };
            let known = matches!(
                class,
                "test-weak"
                    | "edge-case"
                    | "doc-mismatch"
                    | "process"
                    | "spec-gap"
                    | "brief-gap"
                    | "scope/authz"
                    | "budget"
                    | "reviewer-error"
                    | "stale-base"
                    | "map"
                    | "other"
            );
            let evidence = required("evidence")?;
            let evidence = if known {
                evidence.to_owned()
            } else {
                format!("{evidence}\nclass: {class}")
            };
            let clean = |text: &str| {
                wefton_foundation::redact::scrub_secrets(
                    text,
                    &wefton_foundation::redact::held_value_registry(),
                )
            };
            let evidence = clean(&evidence);
            let acceptance = match obj.get("cites") {
                None => false,
                Some(v) => !v.as_str().ok_or_else(invalid)?.trim().is_empty(),
            };
            let mut provenance = Vec::new();
            if let Some(value) = obj.get("provenance") {
                for item in value.as_array().ok_or_else(invalid)? {
                    let obj = item.as_object().ok_or_else(invalid)?;
                    let get = |key: &str| obj.get(key).and_then(|v| v.as_str()).ok_or_else(invalid);
                    let file = get("file")?;
                    let lines = get("lines")?;
                    let sha = get("sha")?;
                    let (first, last) = lines.split_once('-').ok_or_else(invalid)?;
                    if first.is_empty()
                        || last.is_empty()
                        || !first.bytes().all(|b| b.is_ascii_digit())
                        || !last.bytes().all(|b| b.is_ascii_digit())
                    {
                        return Err(invalid());
                    }
                    let first: u64 = first.parse().map_err(|_| invalid())?;
                    let last: u64 = last.parse().map_err(|_| invalid())?;
                    if first == 0 || last < first {
                        return Err(invalid());
                    }
                    provenance.push((clean(file), lines.into(), clean(sha)));
                }
            }
            Ok(Finding {
                id: format!("finding-{}", index + 1),
                text: clean(required("text")?),
                evidence_ref: evidence.clone(),
                dimension: None,
                severity: severity.into(),
                root_cause_class: if known { class } else { "other" }.into(),
                fault,
                diagnosis: Diagnosis::Reported,
                actor: reviewer.into(),
                quote: evidence,
                location: String::new(),
                rule_id: String::new(),
                acceptance,
                provenance,
            })
        })
        .collect()
}

#[cfg(test)]
mod redaction_tests {
    #[test]
    fn missing_finding_field_is_named_for_whole_and_part_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("findings.json");
        std::fs::write(&path, r#"[{"class":"other","severity":"non-blocking","fault":"unknown","text":"remark"}]"#).unwrap();
        let error = super::read(path.to_str(), "reviewer").unwrap_err();
        assert!(error.message.contains("`evidence`"));
        assert!(wefton_feature_ports::review_intake_failure::is_data_error(&error));
    }

    #[test]
    fn finding_text_and_evidence_are_masked() {
        let path =
            std::env::temp_dir().join(format!("wefton-redact-finding-{}", std::process::id()));
        let key = "sk-ant-api03-123456789012345678901234567890";
        let json = format!(
            r#"[{{"class":"other","severity":"blocking","fault":"none","text":"{key}","evidence":"{key}"}}]"#
        );
        std::fs::write(&path, json).unwrap();
        let findings = super::read(path.to_str(), "reviewer").unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!findings[0].text.contains(key));
        assert!(!findings[0].evidence_ref.contains(key));
        assert!(!findings[0].quote.contains(key));
    }
}
