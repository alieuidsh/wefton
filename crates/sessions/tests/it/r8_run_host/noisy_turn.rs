use super::*;

#[test]
fn noisy_turn_keeps_class_error_and_tail() {
    let rig = rig();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    *rig.transport.rate_text.lock().unwrap() = format!(
        "ERROR: HTTP 429 Retry-After: 30\n{}\nfinal diagnostic",
        "noise\n".repeat(600)
    );
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(
        error.details.get("failure_class"),
        Some(&JsonValue::String("rate_limited".into()))
    );
    let JsonValue::String(reason) = &error.details["turn_reason"] else {
        panic!("no diagnostic")
    };
    assert!(reason.contains("ERROR: HTTP 429"));
    assert!(reason.ends_with("final diagnostic"));
    assert!(reason.chars().count() <= 512);
}
