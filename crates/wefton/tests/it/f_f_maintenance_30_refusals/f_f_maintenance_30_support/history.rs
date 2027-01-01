use super::{Fixture, JsonValue, SCHEDULE_PROJECT, SystemTime, setup};
use wefton_maintenance::ops_schedule::{LAST_PASS_SCAN_LIMIT, LastPass, last_completed_pass_at};
use wefton_state_ports::audit::{AuditVerifyOptions, SanitizedAuditEvent};
use wefton_state_ports::store::StatePorts;

fn event(action: &str, scope: &str) -> SanitizedAuditEvent {
    wefton_state_ports::audit::sanitize_audit_event(
        "human:operator",
        action,
        &JsonValue::String(scope.to_string()),
        &JsonValue::Null,
        &JsonValue::Object(Default::default()),
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("F30: sanitize noise event")
}

/// Buries earlier audit records under `count` unrelated events for the same
/// project (same scope, different action, so the pass filter must skip them).
pub fn bury_under_noise(fixture: &Fixture, project: &str, count: usize) {
    let start = fixture
        .state
        .audit()
        .read_tail(1, &mut |_| {})
        .expect("F30: read original tail")
        .last()
        .map_or(0, |row| row.seq);
    let mut bytes = 0_u64;
    let mut last_seq = start;
    let noise = event("f30.noise", project);
    for _ in 0..count {
        last_seq = fixture
            .state
            .audit()
            .append(&noise, &mut |n| bytes += n)
            .expect("F30: append noise event")
            .seq;
    }
    assert_eq!(last_seq, start + count as u64);
    let segments = verify_chain(fixture, last_seq);
    println!("F30 noise={count} append_read_bytes={bytes} segments={segments}");
    if count >= LAST_PASS_SCAN_LIMIT {
        assert!(segments > 1, "long history never rotated");
        assert!(
            (1..32 * 1024 * 1024).contains(&bytes),
            "append reads: {bytes}"
        );
    } else {
        assert_eq!(segments, 1, "short history should fit in one segment");
    }
}

/// Records a pass straight into the audit without touching the store index,
/// like a pass written before the index existed.
pub fn append_audit_only_pass(fixture: &Fixture, project: &str) -> SystemTime {
    fixture
        .state
        .audit()
        .append(&event("maintenance.pass", project), &mut |_| {})
        .expect("F30: append audit pass")
        .ts
}

fn verify_chain(fixture: &Fixture, expected: u64) -> usize {
    // Verification visits each sealed segment, then the active file.
    let mut segments = 0;
    let result = fixture
        .state
        .audit()
        .verify(
            &AuditVerifyOptions {
                active_only: false,
                skip_archive: false,
            },
            &mut |size| {
                assert!(size > 0, "empty audit segment");
                segments += 1;
            },
        )
        .expect("F30: verify audit");
    assert!(result.ok, "broken audit chain: {result:?}");
    assert_eq!(result.count, expected);
    segments
}

/// Scan the identical writer-produced bytes without rotation. This covers
/// the original active-only layout without paying for a second append loop.
pub fn assert_single_segment_scan(fixture: &Fixture, count: u64, expected: LastPass) {
    let control = setup("single_segment_scan");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixture.root.join("audit-segments.json")).expect("read audit manifest"),
    )
    .expect("parse audit manifest");
    let mut bytes = Vec::new();
    for segment in manifest["segments"].as_array().expect("sealed segments") {
        let name = segment["name"].as_str().expect("sealed segment name");
        bytes.extend(
            std::fs::read(fixture.root.join("audit-segments").join(name))
                .expect("read sealed segment"),
        );
    }
    bytes.extend(std::fs::read(fixture.root.join("audit.log")).expect("read active segment"));
    wefton_storage::st_audit_log::append_synced(&control.root.join("audit.log"), &bytes)
        .expect("copy intact history");
    assert_eq!(verify_chain(&control, count), 1);
    assert_eq!(
        last_completed_pass_at(
            control.state.store(),
            control.state.audit(),
            SCHEDULE_PROJECT
        )
        .expect("scan single segment"),
        expected
    );
}
