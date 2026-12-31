use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_storage::st_audit_log::{append_synced, canonical_json, genesis_hash, record_hash};

#[test]
fn canonical_record_written_and_read_back() -> Result<(), Box<dyn std::error::Error>> {
    let record = JsonValue::Object(BTreeMap::from([
        ("z".to_string(), JsonValue::String("line\n".to_string())),
        ("a".to_string(), JsonValue::Number(JsonNumber::Unsigned(1))),
    ]));
    let canonical = canonical_json(&record);
    assert_eq!(canonical, "{\"a\":1,\"z\":\"line\\n\"}");
    assert_eq!(genesis_hash(), "0".repeat(64));
    assert_eq!(
        record_hash(&genesis_hash(), &record),
        "e6a4392bc61c985a3bbaf4461d321b36724e97a7a217a406c27cdd049c5acc0d"
    );
    let dir = std::env::temp_dir().join(format!("wefton-audit-core-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let path = dir.join("audit.jsonl");
    let bytes = format!("{canonical}\n");
    let result = append_synced(&path, bytes.as_bytes());
    assert_eq!(result, Ok(()));
    assert_eq!(std::fs::read(&path)?, bytes.as_bytes());
    std::fs::remove_file(path)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn real_append_links_and_refuses_broken_tail() -> Result<(), Box<dyn std::error::Error>> {
    use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};

    let dir = std::env::temp_dir().join(format!("wefton-audit-append-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let log = open_audit_log(AuditLogOptions {
        file: dir.join("audit.jsonl"),
        lock_timeout: std::time::Duration::ZERO,
        max_segment_bytes: 5_242_880,
    });
    let event = match sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::new()),
        &wefton_foundation::redact::held_value_registry(),
    ) {
        Ok(event) => event,
        Err(error) => panic!("sanitize failed: {error:?}"),
    };
    let first = match log.append(&event, &mut |_| {}) {
        Ok(record) => record,
        Err(error) => panic!("first append failed: {error:?}"),
    };
    let second = match log.append(&event, &mut |_| {}) {
        Ok(record) => record,
        Err(error) => panic!("second append failed: {error:?}"),
    };
    assert_eq!(first.seq, 1);
    assert_eq!(first.prev_hash, genesis_hash());
    assert_eq!(second.seq, 2);
    assert_eq!(second.prev_hash, first.hash);
    let path = dir.join("audit.jsonl");
    let bytes = std::fs::read_to_string(&path)?;
    let rows: Vec<_> = bytes.lines().collect();
    let (Some(first_line), Some(second_line)) = (rows.first(), rows.get(1)) else {
        panic!("expected two rows");
    };
    assert_eq!(rows.get(2), None, "exactly two rows");
    let first_row = match wefton_storage::st_state_files::parse_json_text(first_line) {
        Ok(value) => value,
        Err(error) => panic!("invalid first row: {error:?}"),
    };
    let second_row = match wefton_storage::st_state_files::parse_json_text(second_line) {
        Ok(value) => value,
        Err(error) => panic!("invalid second row: {error:?}"),
    };
    assert_eq!(first.raw, first_row);
    assert_eq!(second.raw, second_row);
    let read = log.read_since(0, &mut |_| {}).expect("read records");
    assert_eq!(read, vec![first.clone(), second.clone()]);
    assert_eq!(log.read_tail(0, &mut |_| {}).unwrap(), vec![]);
    assert_eq!(log.read_tail(1, &mut |_| {}).unwrap(), vec![second.clone()]);
    assert_eq!(
        log.read_tail(10, &mut |_| {}).unwrap(),
        vec![first.clone(), second.clone()]
    );
    let JsonValue::Object(first_fields) = first_row else {
        panic!("first row not object")
    };
    let JsonValue::Object(second_fields) = second_row else {
        panic!("second row not object")
    };
    match first_fields.get("hash") {
        Some(JsonValue::String(hash_text)) => assert_eq!(hash_text, first.hash.as_str()),
        other => panic!("invalid first hash: {other:?}"),
    }
    match second_fields.get("hash") {
        Some(JsonValue::String(hash_text)) => assert_eq!(hash_text, second.hash.as_str()),
        other => panic!("invalid second hash: {other:?}"),
    }
    std::fs::write(&path, format!("{first_line}x\n"))?;
    let error = match log.append(&event, &mut |_| {}) {
        Ok(_) => panic!("broken tail accepted"),
        Err(error) => error,
    };
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::IntegrityFailure
    );
    assert_eq!(error.message, "audit history invalid");
    let reason = error.details.get("reason");
    assert!(matches!(reason, Some(JsonValue::String(s)) if s == "audit_invalid_json"));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
