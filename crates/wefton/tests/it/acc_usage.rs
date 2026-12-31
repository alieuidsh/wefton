//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_foundation::core_error::{JsonNumber, JsonValue};

const PROJECT: &str = "project_6123456789abcdef0123456789abcdef";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

#[test]
#[rustfmt::skip]
fn usage_example_status_inventories_project() {
    let h = harness::Prod::new();
    h.seed_project("project_6123456789abcdef0123456789abcdef");
    let report = h.status().expect("production status succeeds");
    let value: serde_json::Value = serde_json::from_str(&report).expect("status prints JSON");
    assert!(value["projects"] == 1 && value["retention"].get("project_6123456789abcdef0123456789abcdef").is_some(), "retention keyed by project");
}

#[test]
fn quota_before_turn_reports_blocked_window() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let state = h.state_inputs().state.clone();

    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system",
        "runtime.quota_exhausted",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object([("runtime".into(), JsonValue::String("openai.codex".into()))].into()),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&event, &mut |_| {}).unwrap();
    let now = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
    let mut seen = None;
    for _ in 0..2 {
        seen = h
            .quota_before_turn(
                PROJECT,
                "agent:a1",
                &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
                false,
                now,
            )
            .expect("production quota_before_turn runs");
    }
    let hold = seen.expect("blocked window is reported");
    assert!(hold.hint.contains("Extra resets of Codex are announced at https://codex-reset.com (a community site, not by OpenAI)"));
    let rows = state.store().list("usage-blocked", &|_| true).unwrap();
    assert_eq!(rows.len(), 1, "one production usage-blocked row");
    let audit = state.audit().read_since(0, &mut |_| {}).unwrap();
    assert!(
        audit.iter().any(|event| event.action == "usage.blocked"),
        "production usage.blocked audit event"
    );
}

#[test]
fn codex_active_hold_is_found_and_expiry_is_respected() {
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let h = harness::Prod::new();
    let state = h.state_inputs().state.clone();
    runtime_holds::set(
        state.store(),
        RuntimeHold {
            key: HoldKey::new("openai.codex#account", "default").unwrap(),
            set_at: 100,
            reason: "quota".into(),
            kind: HoldKind::Quota {
                reset_at: Some(200),
            },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    assert!(runtime_holds::runtime_is_held(state.store(), "openai.codex", 150).unwrap());
    assert!(!runtime_holds::runtime_is_held(state.store(), "openai.codex", 200).unwrap());
    assert!(!runtime_holds::runtime_is_held(state.store(), "meta.muse", 150).unwrap());
}

#[test]
fn status_inventory_reports_through_production() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let report = h.status().expect("production status succeeds");
    let value: serde_json::Value = serde_json::from_str(&report).expect("status prints JSON");
    assert!(value.get("version").is_some(), "status carries version");
    assert_eq!(value["projects"], 1, "one production project inventoried");
    assert!(
        value["retention"].get(PROJECT).is_some(),
        "retention keyed by the production project"
    );
    let _ = JsonNumber::Unsigned(0);
    let _ = text("x");
}
