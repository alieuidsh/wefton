use super::*;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StoredRecord;

#[test]
fn different_reviewers_keep_local_finding_ids() {
    let dir = std::env::temp_dir().join(format!("split-findings-{}", std::process::id()));
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.join("projects").join("project"),
            lock_timeout: std::time::Duration::from_secs(1),
            max_cache_bytes: 0,
        });
    let mut findings = [
        crate::review::summary_findings::parse_summary_findings(
            "Finding: a.rs:1 | should | what: first remark | REPRO: read",
            "reviewer-a",
            1,
        )
        .remove(0),
        crate::review::summary_findings::parse_summary_findings(
            "Finding: b.rs:2 | should | what: second remark | REPRO: read",
            "reviewer-b",
            1,
        )
        .remove(0),
    ];
    let original = findings.clone();
    let changes = finding_rule_changes(&mut findings, "project", &[], None, &store).unwrap();
    assert_eq!(changes.len(), 2);
    for (linked, original) in findings.iter().zip(&original) {
        let mut kept = linked.clone();
        kept.rule_id.clear();
        assert_eq!(&kept, original);
    }
    assert_ne!(findings[0].rule_id, findings[1].rule_id);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn finding_validation_names_each_missing_field() {
    let dir = std::env::temp_dir().join(format!("finding-fields-{}", std::process::id()));
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.join("projects/project"),
            lock_timeout: std::time::Duration::from_secs(1),
            max_cache_bytes: 0,
        });
    let original = crate::review::summary_findings::parse_summary_findings(
        "Finding: a.rs:1 | should | what: remark",
        "reviewer",
        1,
    )
    .remove(0);
    for field in ["id", "text", "evidence_ref", "project", "rule_id"] {
        let mut f = original.clone();
        let project = if field == "project" { " " } else { "project" };
        match field {
            "id" => f.id.clear(),
            "text" => f.text.clear(),
            "evidence_ref" => f.evidence_ref = " ".into(),
            "rule_id" => f.rule_id = "wrong".into(),
            _ => {}
        }
        let error = finding_rule_changes(&mut [f], project, &[], None, &store).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert!(error.message.contains(&format!("`{field}`")), "{error:?}");
    }
    let mut conflicting = vec![original.clone(), original];
    conflicting[1].text = "different meaning".into();
    assert_eq!(
        finding_rule_changes(&mut conflicting, "project", &[], None, &store)
            .unwrap()
            .len(),
        2
    );
    assert_ne!(conflicting[0].rule_id, conflicting[1].rule_id);
    std::fs::remove_dir_all(dir).ok();
}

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
