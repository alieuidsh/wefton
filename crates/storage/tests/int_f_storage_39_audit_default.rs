//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::time::Duration;

use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
use wefton_storage::st_audit_log::{
    AuditLogOptions, default_audit_max_segment_bytes, open_audit_log,
};

fn fixture_dir(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(name);
    std::fs::create_dir(&dir).unwrap();
    println!("fixture root: {}", root.path().display());
    (root, dir)
}

fn large_event(payload_len: usize) -> wefton_state_ports::audit::SanitizedAuditEvent {
    let data = JsonValue::Object(BTreeMap::from([(
        "note".to_string(),
        JsonValue::String("x".repeat(payload_len)),
    )]));
    match sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    ) {
        Ok(event) => event,
        Err(error) => panic!("sanitize: {error:?}"),
    }
}

#[test]
fn int_f_storage_39_default_accepts_record_above_decimal_five_mb() {
    let (_root, dir) = fixture_dir("wefton int 39 備份");
    let event = large_event(5_100_000);
    let log = open_audit_log(AuditLogOptions {
        file: dir.join("audit.log"),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let result = log.append(&event, &mut |_| {});
    assert!(
        result.is_ok(),
        "production default must accept a line above decimal 5 MB: {:?}",
        result.as_ref().err()
    );
    let record = result.unwrap();
    assert_eq!(record.seq, 1);
    let bytes = std::fs::read(dir.join("audit.log")).unwrap();
    assert!(
        bytes.len() > 5_000_000 && bytes.len() < 5_242_880,
        "final line must sit between the old decimal cap and the 5 MiB default, got {}",
        bytes.len()
    );
    assert_eq!(bytes.last(), Some(&b'\n'));
    let parsed: serde_json::Value = serde_json::from_slice(&bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(
        parsed.get("seq"),
        Some(&serde_json::Value::Number(serde_json::Number::from(1)))
    );
    assert!(
        parsed
            .get("hash")
            .is_some_and(|hash| hash.as_str().is_some_and(|hash| hash.len() == 64))
    );

    assert_eq!(
        wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        5_242_880,
        "production default must be exactly 5 MiB"
    );
    assert_eq!(default_audit_max_segment_bytes(), 5_242_880);
    let strict = open_audit_log(AuditLogOptions {
        file: dir.join("strict.log"),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: 5_000_000,
    });
    let refused = strict.append(&event, &mut |_| {});
    assert!(
        refused.is_err(),
        "an explicitly configured 5_000_000 cap must still refuse the line"
    );
    let error = refused.unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("audit_segment_full".to_string()))
    );
}

#[test]
fn int_f_storage_39_todo_count() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let audit_log = std::fs::read_to_string(root.join("src/st_audit_log.rs")).unwrap();
    let backup = std::fs::read_to_string(root.join("src/st_backup.rs")).unwrap();
    let store = std::fs::read_to_string(root.join("src/st_store.rs")).unwrap();
    let count = |text: &str| text.matches("todo!").count() + text.matches("unimplemented!").count();
    assert_eq!(count(&audit_log), 0, "st_audit_log.rs must keep no todo");
    assert_eq!(count(&backup), 0, "st_backup.rs must keep no todo");
    assert_eq!(count(&store), 0, "st_store.rs must keep no todo");
    assert!(
        audit_log.contains("pub const fn default_audit_max_segment_bytes"),
        "the audit default must be implemented"
    );
    assert!(
        backup.contains("verify::verify(filesystem, classification, target_dir, key, data_dir)"),
        "verify_backup must delegate to the implemented verifier"
    );
    assert_eq!(default_audit_max_segment_bytes(), 5_242_880);
}
