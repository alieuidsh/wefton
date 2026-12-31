use std::collections::BTreeMap;
use wefton_agents::agent_lifecycle::validate_spawn_model;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_model_rules::model_policy::{
    CatalogEntry, ModelAssignments, ModelPolicy, RoleAssignments,
};

const SECRET: &str = "__SYNTHETICSECRET__";

fn row(model: &str) -> CatalogEntry {
    CatalogEntry {
        cli: "tool".into(),
        model: model.into(),
        efforts: vec!["high".into()],
        cli_id: None,
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn policy(catalog: Vec<CatalogEntry>) -> ModelPolicy {
    ModelPolicy {
        catalog,
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::from([(
                "tool".into(),
                RoleAssignments {
                    leader: None,
                    worker: None,
                    reviewer: None,
                },
            )]),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 1,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}

fn assert_redacted(error: &wefton_foundation::core_error::WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.details.get("reason").is_some_and(
            |reason_value| matches!(reason_value, JsonValue::String(text) if text == reason)
        ),
        "refusal carries its reason"
    );
    assert!(
        error.message.contains("model name"),
        "refusal names the model field"
    );
    assert!(
        !error.message.contains(SECRET),
        "supplied model echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "supplied model echoed in error debug"
    );
}

#[test]
fn unknown_spawn_model_value_redacted() {
    let error = validate_spawn_model(&policy(vec![row("fixture")]), "tool", Some(SECRET), None)
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "model_not_in_catalog");
    assert!(
        error.message.contains("closest catalog id: fixture"),
        "closest catalog hint kept"
    );
}

#[test]
fn ambiguous_spawn_model_value_redacted() {
    let catalog = vec![row("syntheticsecret"), row("SyntheticSecret")];
    let error = validate_spawn_model(&policy(catalog), "tool", Some(SECRET), None)
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "model_ambiguous");
}

#[test]
fn effort_with_poisoned_catalog_model_redacted() {
    let error = validate_spawn_model(
        &policy(vec![row(SECRET)]),
        "tool",
        Some(SECRET),
        Some(SECRET),
    )
    .expect_err("expected InvalidInput");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("effort_not_in_model".into())),
        "refusal carries its reason"
    );
    assert!(
        error
            .message
            .contains("effort is not supported by the selected model"),
        "poisoned catalog model withheld"
    );
    assert!(
        !error.message.contains(SECRET),
        "supplied model echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "supplied model echoed in error debug"
    );
}

#[test]
fn effort_with_alias_selected_poisoned_catalog_redacted() {
    let mut catalog_row = row(SECRET);
    catalog_row.cli_id = Some("a".into());
    let error = validate_spawn_model(&policy(vec![catalog_row]), "tool", Some("a"), Some(SECRET))
        .expect_err("expected InvalidInput");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("effort_not_in_model".into())),
        "refusal carries its reason"
    );
    assert!(
        error
            .message
            .contains("effort is not supported by the selected model"),
        "alias-selected catalog model withheld"
    );
    assert!(
        !error.message.contains(SECRET),
        "supplied effort echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "supplied effort echoed in error debug"
    );
}

#[test]
fn unknown_with_effort_poisoned_closest_redacted() {
    let error = validate_spawn_model(
        &policy(vec![row(SECRET)]),
        "tool",
        Some("missing"),
        Some(SECRET),
    )
    .expect_err("expected InvalidInput");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("model_not_in_catalog".into())),
        "refusal carries its reason"
    );
    assert!(
        error.message.contains("closest catalog id: none"),
        "effort-poisoned closest hint withheld"
    );
    assert!(
        !error.message.contains(SECRET),
        "supplied effort echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "supplied effort echoed in error debug"
    );
}

#[test]
fn unknown_with_poisoned_closest_redacted() {
    let catalog = vec![row("pre-__SYNTHETICSECRET__")];
    let error = validate_spawn_model(&policy(catalog), "tool", Some(SECRET), None)
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "model_not_in_catalog");
    assert!(
        error.message.contains("closest catalog id: none"),
        "poisoned closest hint withheld"
    );
}
#[test]
fn pmg38_alias_spawn_checks_exact_effort_and_ambiguity() {
    let mut entries = Vec::new();
    for runtime in ["google.agy", "agy", "community.agy"] {
        let mut item = row("fixture");
        item.cli = runtime.into();
        let one = policy(vec![item.clone()]);
        for name in ["google.agy", "agy", "community.agy"] {
            assert_eq!(
                validate_spawn_model(&one, name, Some("fixture"), Some("high"))
                    .unwrap()
                    .as_deref(),
                Some("fixture")
            );
            assert!(validate_spawn_model(&one, name, Some("fixture"), Some("low")).is_err());
        }
        entries.push(item);
    }
    let err = validate_spawn_model(
        &policy(entries),
        "google.agy",
        Some("fixture"),
        Some("high"),
    )
    .unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("model_ambiguous".into())
    );
}

#[test]
fn explicit_unknown_model_passes_through_unchanged() {
    assert_eq!(
        wefton_agents::agent_lifecycle::validate_spawn_model_explicit(
            &policy(vec![row("existing")]),
            "tool",
            "future-model",
            None
        )
        .unwrap()
        .as_deref(),
        Some("future-model")
    );
}

#[test]
fn explicit_unknown_model_respects_allow_and_deny_restrictions() {
    let mut restricted = policy(vec![row("existing")]);
    restricted.denied_models.push("tool/future-model".into());
    assert!(
        wefton_agents::agent_lifecycle::validate_spawn_model_explicit(
            &restricted,
            "tool",
            "future-model",
            None
        )
        .is_err()
    );
    restricted.denied_models.clear();
    restricted.allowed_models.push("tool/existing".into());
    assert!(
        wefton_agents::agent_lifecycle::validate_spawn_model_explicit(
            &restricted,
            "tool",
            "future-model",
            None
        )
        .is_err()
    );
}
