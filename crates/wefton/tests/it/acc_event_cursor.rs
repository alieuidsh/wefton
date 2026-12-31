//! ACCEPTANCE:
#![cfg(target_os = "linux")]

#[test]
fn acc_event_cursor_production_entry_smoke() {
    let cursor =
        wefton_messages::wait_events::parse_wait_cursor(Some("m1.a2.r3")).expect("valid cursor");
    assert_eq!(cursor.message_seq, Some(1));
    assert_eq!(cursor.audit_seq, Some(2));
    assert_eq!(cursor.run_ended_ms, Some(3));
    assert_eq!(
        wefton_messages::wait_events::format_wait_cursor(&cursor),
        "m1.a2.r3"
    );
    assert!(wefton_messages::wait_events::parse_wait_cursor(Some("m01.a2.r3")).is_err());
    assert_eq!(wefton_messages::wait_events::default_wait_timeout_s(), 600);
    assert_eq!(wefton_messages::wait_events::max_wait_timeout_s(), 3600);
}
