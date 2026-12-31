//! ACCEPTANCE:
use wefton_foundation::core_error::JsonValue;
use wefton_sessions::session_command::host_run_record::COLLECTION;
use wefton_state_ports::store::StorePort;

fn unsigned_field(row: &wefton_state_ports::store::StoredRecord, name: &str) -> u64 {
    match row.fields.get(name) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => *v,
        other => panic!("host-run record missing unsigned {name}: {other:?}"),
    }
}

#[test]
fn opt_o20_pack_layer_bytes_acceptance() {
    // (3) Production path: a full host turn (role_pack::build + render_pack
    // in host_turn::run) stores the pack layer numbers in the turn
    // (native-rpc) record, and run_status reads them back.
    let rig = crate::r8_run_host::rig();
    let text = crate::r8_run_host::role_pack_host_tests::run(&rig, "run1", true);
    assert!(
        text.contains("Context pack (role: worker)"),
        "sent turn has no pack:\n{text}"
    );

    let rows = rig
        .state
        .project
        .list(COLLECTION, &|row| {
            matches!(row.fields.get("kind"), Some(JsonValue::String(k)) if k == "native-rpc")
        })
        .unwrap();
    assert_eq!(rows.len(), 1, "expected one native-rpc turn record");
    let row = &rows[0];
    let layer1 = unsigned_field(row, "packLayer1Bytes");
    let layer2 = unsigned_field(row, "packLayer2Bytes");
    let layer3_inlined = unsigned_field(row, "packLayer3InlinedBytes");
    let layer3_available = unsigned_field(row, "packLayer3AvailableBytes");
    let framing = unsigned_field(row, "packFramingBytes");
    assert!(
        layer2 > 0,
        "worker pack fields must count in layer2: row={:?}",
        row.fields
    );
    assert_eq!(layer3_inlined, 0);
    assert!(layer1 + layer2 + framing > 0);

    // Read back through the command that shows a run record: run_status.
    let run = rig
        .session
        .run_status("run1")
        .expect("run_status must read back the turn record");
    let JsonValue::Object(details) = &run.details else {
        panic!("run details must be an object: {:?}", run.details);
    };
    let detail = |name: &str| match details.get(name) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => *v,
        other => panic!("run_status details missing {name}: {other:?}"),
    };
    assert_eq!(detail("packLayer1Bytes"), layer1);
    assert_eq!(detail("packLayer2Bytes"), layer2);
    assert_eq!(detail("packLayer3InlinedBytes"), layer3_inlined);
    assert_eq!(detail("packLayer3AvailableBytes"), layer3_available);
    assert_eq!(detail("packFramingBytes"), framing);
}
