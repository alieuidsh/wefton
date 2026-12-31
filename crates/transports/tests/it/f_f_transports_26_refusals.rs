//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[test]
fn answer_permission_not_in_first_release() {
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = wefton_feature_ports::compose::service_handles(&graph);
    let gate = wefton_transports::acp_permission::PermissionGate {
        allow_all_permissions: false,
        write: false,
        permission_mode: None,
    };
    let roots: &[wefton_transports::acp_permission::ReadRoot] = &[];
    let held = wefton_foundation::redact::held_value_registry();
    let deadline = wefton_contracts::turn_contract::TurnDeadline {
        expires_at: std::time::Instant::now(),
        cleanup_budget: std::time::Duration::ZERO,
    };
    let error = wefton_transports::acp_permission::answer_permission(
        &handles,
        &JsonValue::Null,
        &gate,
        roots,
        &held,
        &deadline,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "acp_approval_not_in_first_release".into()
        ))
    );
}

#[test]
fn gated_allow_matrix() {
    use wefton_transports::acp_permission::{PermissionGate, PermissionMode};
    let gated = Some(PermissionMode::Gated);
    assert!(wefton_transports::acp_permission::gated_allow(
        &PermissionGate {
            allow_all_permissions: true,
            write: false,
            permission_mode: None,
        }
    ));
    assert!(wefton_transports::acp_permission::gated_allow(
        &PermissionGate {
            allow_all_permissions: false,
            write: true,
            permission_mode: gated.clone(),
        }
    ));
    assert!(!wefton_transports::acp_permission::gated_allow(
        &PermissionGate {
            allow_all_permissions: false,
            write: true,
            permission_mode: None,
        }
    ));
    assert!(!wefton_transports::acp_permission::gated_allow(
        &PermissionGate {
            allow_all_permissions: false,
            write: false,
            permission_mode: gated,
        }
    ));
}

#[test]
fn report_bounds_are_first_release_values() {
    assert_eq!(wefton_transports::acp_permission::report_title_chars(), 120);
    assert_eq!(
        wefton_transports::acp_permission::approval_decision_bound_ms(),
        300000
    );
    assert_eq!(
        wefton_transports::session_rpc_compact::rpc_shutdown_grace_ms(),
        5000
    );
    assert_eq!(wefton_transports::session_rpc_compact::kill_wait_ms(), 5000);
}

#[test]
fn empty_roots_deny_and_granted_write_answers_allow() {
    use std::collections::BTreeMap;
    let tool_call = JsonValue::Object(BTreeMap::from([
        ("title".to_string(), JsonValue::String("read".into())),
        ("kind".to_string(), JsonValue::String("read".into())),
    ]));
    let params = JsonValue::Object(BTreeMap::from([("toolCall".to_string(), tool_call)]));
    let roots: &[wefton_transports::acp_permission::ReadRoot] = &[];
    assert!(!wefton_transports::acp_permission::read_permission_allowed(
        &params, roots
    ));
    let options = JsonValue::Array(vec![
        JsonValue::Object(BTreeMap::from([
            (
                "optionId".to_string(),
                JsonValue::String("allow-once".into()),
            ),
            ("kind".to_string(), JsonValue::String("allow_once".into())),
        ])),
        JsonValue::Object(BTreeMap::from([
            (
                "optionId".to_string(),
                JsonValue::String("reject-once".into()),
            ),
            ("kind".to_string(), JsonValue::String("reject_once".into())),
        ])),
    ]);
    let mut with_options = match params.clone() {
        JsonValue::Object(mut map) => {
            map.insert("options".to_string(), options);
            JsonValue::Object(map)
        }
        other => other,
    };
    assert_eq!(
        wefton_transports::acp_permission::permission_answer(&with_options, true, roots),
        wefton_transports::acp_permission::PermissionAnswer::Selected {
            option_id: "allow-once".to_string()
        }
    );
    assert_eq!(
        wefton_transports::acp_permission::permission_answer(&with_options, false, roots),
        wefton_transports::acp_permission::PermissionAnswer::Selected {
            option_id: "reject-once".to_string()
        }
    );
    if let JsonValue::Object(map) = &mut with_options {
        map.remove("options");
    }
    assert_eq!(
        wefton_transports::acp_permission::permission_answer(&with_options, true, roots),
        wefton_transports::acp_permission::PermissionAnswer::Cancelled
    );
    let held = wefton_foundation::redact::held_value_registry();
    assert!(
        wefton_transports::acp_permission::permission_rejection(&params, true, roots, &held)
            .is_none()
    );
}

#[test]
fn permission_rejection_scrubs_held_values_through_entry() {
    use std::collections::BTreeMap;
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "SECRET-KEY-9");
    let roots: &[wefton_transports::acp_permission::ReadRoot] = &[];
    let keyed = JsonValue::Object(BTreeMap::from([(
        "toolCall".to_string(),
        JsonValue::Object(BTreeMap::from([
            ("title".to_string(), JsonValue::String("apply".into())),
            ("kind".to_string(), JsonValue::String("other".into())),
            (
                "rawInput".to_string(),
                JsonValue::Object(BTreeMap::from([
                    ("SECRET-KEY-9".to_string(), JsonValue::String("x".into())),
                    (
                        "filepath".to_string(),
                        JsonValue::String("/work/x.js".into()),
                    ),
                ])),
            ),
        ])),
    )]));
    let report =
        wefton_transports::acp_permission::permission_rejection(&keyed, false, roots, &held)
            .expect("reports");
    assert_eq!(
        report.reason,
        wefton_transports::acp_permission::RejectionReason::WriteDisabled
    );
    assert_eq!(
        report.raw_input_keys,
        vec!["***".to_string(), "filepath".to_string()]
    );
    assert!(
        !report
            .raw_input_keys
            .iter()
            .any(|key| key.contains("SECRET-KEY-9"))
    );
    let kinded = JsonValue::Object(BTreeMap::from([(
        "toolCall".to_string(),
        JsonValue::Object(BTreeMap::from([
            ("title".to_string(), JsonValue::String("plain title".into())),
            ("kind".to_string(), JsonValue::String("SECRET-KEY-9".into())),
            (
                "rawInput".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "filepath".to_string(),
                    JsonValue::String("/work/x.js".into()),
                )])),
            ),
        ])),
    )]));
    let report =
        wefton_transports::acp_permission::permission_rejection(&kinded, false, roots, &held)
            .expect("kind reports");
    assert_eq!(
        report.reason,
        wefton_transports::acp_permission::RejectionReason::WriteDisabled
    );
    assert_eq!(report.kind, "***");
    let titled = JsonValue::Object(BTreeMap::from([(
        "toolCall".to_string(),
        JsonValue::Object(BTreeMap::from([
            (
                "title".to_string(),
                JsonValue::String("apply SECRET-KEY-9".into()),
            ),
            ("kind".to_string(), JsonValue::String("other".into())),
            (
                "rawInput".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "filepath".to_string(),
                    JsonValue::String("/work/x.js".into()),
                )])),
            ),
        ])),
    )]));
    let report =
        wefton_transports::acp_permission::permission_rejection(&titled, false, roots, &held)
            .expect("title reports");
    assert_eq!(
        report.reason,
        wefton_transports::acp_permission::RejectionReason::WriteDisabled
    );
    assert!(!report.title.contains("SECRET-KEY-9"));
}
