use std::collections::BTreeMap;
use wefton_feature_ports::model_choice::{
    TaskTierMap, TaskTierMapEntries, TaskTierMapProvenance, Tier, TierConfidence, TierEvidence,
    TierEvidenceSource, TierOverride,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{
    self, CatalogEntry, ModelAssignment, ModelAssignments, ModelPolicy, RoleAssignments,
};
use wefton_model_rules::prices::{ModelPrice, PriceVerified};

fn json(v: serde_json::Value) -> JsonValue {
    match v {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(v) => JsonValue::Bool(v),
        serde_json::Value::Number(v) => JsonValue::Number(if let Some(n) = v.as_u64() {
            JsonNumber::Unsigned(n)
        } else if let Some(n) = v.as_i64() {
            JsonNumber::Signed(n)
        } else {
            JsonNumber::Float(v.as_f64().unwrap())
        }),
        serde_json::Value::String(v) => JsonValue::String(v),
        serde_json::Value::Array(v) => JsonValue::Array(v.into_iter().map(json).collect()),
        serde_json::Value::Object(v) => {
            JsonValue::Object(v.into_iter().map(|(k, v)| (k, json(v))).collect())
        }
    }
}
fn basic() -> serde_json::Value {
    serde_json::json!({"catalog":[{"cli":"cli","model":"Model A","efforts":["high"]}],"assignments":{"leader":null,"cli":{"leader":null,"worker":null,"reviewer":null}},"revision":1})
}
fn typed() -> ModelPolicy {
    ModelPolicy {
        catalog: vec![CatalogEntry {
            cli: "cli".into(),
            model: "Model A".into(),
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
        }],
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::from([(
                "cli".into(),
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
fn err(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}
fn assignment(model: &str, effort: Option<&str>) -> ModelAssignment {
    ModelAssignment {
        model: model.into(),
        effort: effort.map(str::to_string),
    }
}

fn full_fixture() -> (serde_json::Value, ModelPolicy) {
    let mut v = basic();
    v["catalog"][0]["cliId"] = serde_json::json!("a");
    v["catalog"][0]["price"] = serde_json::json!({"input_per_mtok":1.0,"cached_input_per_mtok":null,"output_per_mtok":2.0,"currency":"USD","source":"https://example.test","fetched_at":"1970-01-01","verified":true});
    v["catalog"][0]["effort_multipliers"] = serde_json::json!({"high":2.0});
    v["catalog"][0]["tier_evidence"] = serde_json::json!({"tier":"top","source":"registry","source_ref":"ref","observed_at":"1970-01-01T00:00:00.000Z","revised_at":"2000-02-29T00:00:00.000Z","rule":"r","version":"v","confidence":"curated"});
    v["catalog"][0]["tier_override"] = serde_json::json!({"tier":"light","actor":"human:a","changed_at":"1970-01-01T00:00:00.000Z","reason":"why","policy_revision":1,"event_id":"e"});
    v["catalog"][0]["probed_at"] = serde_json::json!(1700000000u64);
    v["catalog"][0]["binary_hash"] = serde_json::json!("abc123");
    v["task_tier_map"] = serde_json::json!({"version":1,"entries":{"design_draft":"top","review":"top","implementation":"working","test_run":"working","code_fix":"working","build":"working","mechanical_edit":"working"},"provenance":{"actor":"human:a","changed_at":"1970-01-01T00:00:00.000Z","policy_revision":1,"event_id":"e"}});
    v["assignments"]["leader"] = serde_json::json!({"model":"Model A","effort":null});
    v["assignments"]["cli"]["worker"] = serde_json::json!({"model":"Model A","effort":"high"});
    v["leaderAgentId"] = serde_json::json!("agent");
    v["agentOverrides"] = serde_json::json!({"agent":{"model":"a","effort":"high"}});
    v["updatedAt"] = serde_json::json!("now");
    let mut expected = typed();
    let row = &mut expected.catalog[0];
    row.cli_id = Some("a".into());
    row.price = Some(ModelPrice {
        input_per_mtok: 1.0,
        cached_input_per_mtok: None,
        output_per_mtok: 2.0,
        currency: "USD".into(),
        source: "https://example.test".into(),
        fetched_at: "1970-01-01".into(),
        verified: PriceVerified::Yes,
    });
    row.effort_multipliers = Some(BTreeMap::from([("high".into(), 2.0)]));
    row.tier_evidence = Some(TierEvidence {
        tier: Tier::Top,
        source: TierEvidenceSource::Registry,
        source_ref: "ref".into(),
        observed_at: std::time::UNIX_EPOCH,
        revised_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(951782400),
        rule: "r".into(),
        version: "v".into(),
        confidence: TierConfidence::Curated,
    });
    row.tier_override = Some(TierOverride {
        tier: Tier::Light,
        actor: "human:a".into(),
        changed_at: std::time::UNIX_EPOCH,
        reason: "why".into(),
        policy_revision: 1,
        event_id: "e".into(),
    });
    row.probed_at = Some(1700000000);
    row.probed_binary_hash = Some("abc123".into());
    expected.task_tier_map = Some(TaskTierMap {
        version: 1,
        entries: TaskTierMapEntries {
            design_draft: Tier::Top,
            review: Tier::Top,
            implementation: Tier::Working,
            test_run: Tier::Working,
            code_fix: Tier::Working,
            build: Tier::Working,
            mechanical_edit: Tier::Working,
        },
        provenance: Some(TaskTierMapProvenance {
            actor: "human:a".into(),
            changed_at: std::time::UNIX_EPOCH,
            policy_revision: 1,
            event_id: "e".into(),
        }),
    });
    expected.assignments.leader = Some(assignment("Model A", None));
    expected.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment("Model A", Some("high")));
    expected.leader_agent_id = Some("agent".into());
    expected
        .agent_overrides
        .insert("agent".into(), assignment("a", Some("high")));
    (v, expected)
}
#[test]
fn decode_valid_envelope_full() {
    let (v, expected) = full_fixture();
    let result = model_policy::decode_model_policy(&json(v));
    assert!(result == Ok(expected.clone()), "full policy");
    assert!(
        model_policy::validate_model_policy(&expected) == Ok(()),
        "full policy validates"
    );
}
#[test]
fn decode_optional_fields_absent() {
    assert!(
        model_policy::decode_model_policy(&json(basic())) == Ok(typed()),
        "optional fields"
    );
}
#[test]
fn decode_refuses_malformed() {
    let mut cases = Vec::new();
    for revision in [
        serde_json::json!("1"),
        serde_json::json!(-1),
        serde_json::json!(1.5),
    ] {
        let mut v = basic();
        v["revision"] = revision;
        cases.push((v, "policy needs a catalog array and an assignments object"));
    }
    let mut v = basic();
    v["extra"] = serde_json::json!(1);
    cases.push((v, "unknown key in model policy: extra"));
    let mut v = basic();
    v["catalog"][0]["extra"] = serde_json::json!(1);
    cases.push((v, "unknown key in model policy: extra"));
    let mut v = basic();
    v["assignments"] = serde_json::json!([]);
    cases.push((v, "policy needs a catalog array and an assignments object"));
    let mut v = basic();
    v["catalog"][0]["tier_override"] = serde_json::json!({"tier":"top","actor":"human:a","changed_at":"2000-02-30T00:00:00.000Z","reason":"x","policy_revision":1,"event_id":"e"});
    cases.push((v, "policy needs a catalog array and an assignments object"));
    for (v, message) in cases {
        assert!(
            model_policy::decode_model_policy(&json(v)) == Err(err("policy_invalid", message)),
            "malformed policy"
        );
    }
}
#[test]
fn validate_refuses_catalog_duplicate() {
    let mut p = typed();
    p.catalog.push(p.catalog[0].clone());
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err("catalog_duplicate", "catalog lists an entry twice")),
        "duplicate"
    );
}
#[test]
fn validate_refuses_unknown_runtime() {
    let mut p = typed();
    let roles = p.assignments.runtimes.remove("cli").unwrap();
    p.assignments.runtimes.insert("other".into(), roles);
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err(
                "assignment_cli_unknown",
                "assignments.other: no such CLI in the catalog; run wefton maintenance --project <id> --actor human:<name>, then set assignments"
            )),
        "runtime"
    );
}
#[test]
fn validate_refuses_model_and_effort_outside_catalog() {
    let mut p = typed();
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment("missing", None));
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err(
                "model_not_in_catalog",
                "assignments.cli.worker uses a model name which cli does not list; valid names: Model A; run wefton maintenance --project <id> --actor human:<name>, then set assignments"
            )),
        "role model"
    );
    let mut p = typed();
    p.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment("Model A", Some("low")));
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err(
                "effort_not_in_model",
                "assignments.cli.worker uses an effort not allowed for the selected model"
            )),
        "role effort"
    );
    let mut p = typed();
    p.agent_overrides
        .insert("a".into(), assignment("missing", None));
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err(
                "model_not_in_catalog",
                "agentOverrides.a uses a model absent from the catalog"
            )),
        "override model"
    );
    let mut p = typed();
    p.agent_overrides
        .insert("a".into(), assignment("Model A", Some("low")));
    assert!(
        model_policy::validate_model_policy(&p)
            == Err(err(
                "effort_not_in_model",
                "agentOverrides.a uses an unsupported effort"
            )),
        "override effort"
    );
}

#[test]
fn decode_edge_refusals() {
    let generic = "policy needs a catalog array and an assignments object";
    let cases = [
        ("/catalog", None, "policy_invalid", generic),
        (
            "/catalog",
            Some(serde_json::json!({})),
            "policy_invalid",
            generic,
        ),
        ("/assignments", None, "policy_invalid", generic),
        (
            "/assignments",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        ("/revision", None, "policy_invalid", generic),
        (
            "/revision",
            Some(serde_json::json!(-1)),
            "policy_invalid",
            generic,
        ),
        (
            "/revision",
            Some(serde_json::json!(1.5)),
            "policy_invalid",
            generic,
        ),
        (
            "/leaderAgentId",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/agentOverrides",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/updatedAt",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/version",
            Some(serde_json::json!(2)),
            "policy_invalid",
            generic,
        ),
        ("/catalog/0/cli", None, "policy_invalid", generic),
        (
            "/catalog/0",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/assignments/leader/model",
            None,
            "assignment_invalid",
            "assignments.leader must be null or {model, effort}",
        ),
        (
            "/assignments/leader",
            Some(serde_json::json!([])),
            "assignment_invalid",
            "assignments.leader must be null or {model, effort}",
        ),
        (
            "/assignments/leader/model",
            Some(serde_json::json!("")),
            "assignment_invalid",
            "assignments.leader must be null or {model, effort}",
        ),
        (
            "/assignments/leader/model",
            Some(serde_json::json!(" ")),
            "assignment_invalid",
            "assignments.leader must be null or {model, effort}",
        ),
        (
            "/assignments/cli",
            Some(serde_json::json!([])),
            "assignment_invalid",
            "assignments.cli must be an object of roles",
        ),
        (
            "/assignments/cli/reviewer",
            None,
            "assignment_role_missing",
            "assignments.cli.reviewer is missing",
        ),
        (
            "/catalog/0/price/input_per_mtok",
            None,
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/price",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/price/input_per_mtok",
            Some(serde_json::json!(-1)),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_evidence/source",
            None,
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_evidence",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_evidence/tier",
            Some(serde_json::json!("wrong")),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_override/tier",
            None,
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_override",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_override/changed_at",
            Some(serde_json::json!("bad")),
            "policy_invalid",
            generic,
        ),
        (
            "/catalog/0/tier_override/changed_at",
            Some(serde_json::json!("9999-99-99T99:99:99.999Z")),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/entries/review",
            None,
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/entries",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/entries/review",
            Some(serde_json::json!("wrong")),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/provenance/actor",
            None,
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/provenance",
            Some(serde_json::json!([])),
            "policy_invalid",
            generic,
        ),
        (
            "/task_tier_map/provenance/changed_at",
            Some(serde_json::json!("bad")),
            "policy_invalid",
            generic,
        ),
    ];
    for (pointer, replacement, reason, message) in cases {
        let (mut value, _) = full_fixture();
        if let Some(replacement) = replacement {
            *value.pointer_mut(pointer).unwrap() = replacement;
        } else {
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            value
                .pointer_mut(parent)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(key);
        }
        assert!(
            model_policy::decode_model_policy(&json(value)) == Err(err(reason, message)),
            "edge refusal"
        );
    }
    for pointer in [
        "/task_tier_map",
        "/catalog/0",
        "/assignments/leader",
        "/assignments/cli",
        "/catalog/0/price",
        "/catalog/0/tier_evidence",
        "/catalog/0/tier_override",
        "/task_tier_map/entries",
        "/task_tier_map/provenance",
    ] {
        let (mut value, _) = full_fixture();
        value
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("extra".into(), serde_json::json!(true));
        assert!(
            model_policy::decode_model_policy(&json(value))
                == Err(err("policy_invalid", "unknown key in model policy: extra")),
            "unknown fixed key"
        );
    }
}

#[test]
fn decode_edge_values() {
    let (mut value, mut expected) = full_fixture();
    value["catalog"] = serde_json::json!([]);
    expected.catalog.clear();
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected),
        "empty catalog"
    );
    for text in ["", " "] {
        let (mut value, mut expected) = full_fixture();
        value["leaderAgentId"] = serde_json::json!(text);
        expected.leader_agent_id = Some(text.into());
        assert!(
            model_policy::decode_model_policy(&json(value)) == Ok(expected),
            "leader text preserved for validation"
        );
    }
    for text in ["", " ", "9999-99-99T99:99:99.999Z"] {
        let (mut value, expected) = full_fixture();
        value["updatedAt"] = serde_json::json!(text);
        assert!(
            model_policy::decode_model_policy(&json(value)) == Ok(expected),
            "metadata text ignored"
        );
    }
    let (mut value, mut expected) = full_fixture();
    value["revision"] = serde_json::json!(u64::MAX);
    expected.revision = u64::MAX;
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected),
        "maximum revision"
    );
}

#[test]
fn validate_edge_refusals() {
    for id in ["", " "] {
        let mut policy = typed();
        policy.leader_agent_id = Some(id.into());
        assert!(
            model_policy::validate_model_policy(&policy)
                == Err(err(
                    "policy_invalid",
                    "leaderAgentId must be null or a non-empty string"
                )),
            "leader id"
        );
    }
    for cli in ["", " "] {
        let mut policy = typed();
        policy.catalog[0].cli = cli.into();
        assert!(
            model_policy::validate_model_policy(&policy)
                == Err(err(
                    "catalog_entry_invalid",
                    "each catalog entry needs cli, model and efforts; cliId and price are optional"
                )),
            "catalog cli"
        );
    }
    for id in ["", " "] {
        let mut policy = typed();
        policy
            .agent_overrides
            .insert(id.into(), assignment("Model A", None));
        assert!(
            model_policy::validate_model_policy(&policy)
                == Err(err(
                    "policy_invalid",
                    "agentOverrides keys must be agent ids"
                )),
            "override id"
        );
    }
}

#[test]
fn decode_edge_references() {
    let (mut value, mut expected) = full_fixture();
    let row = value["catalog"][0].clone();
    value["catalog"].as_array_mut().unwrap().push(row);
    expected.catalog.push(expected.catalog[0].clone());
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected),
        "duplicate catalog rows preserved"
    );
    let (mut value, mut expected) = full_fixture();
    let roles = value["assignments"]
        .as_object_mut()
        .unwrap()
        .remove("cli")
        .unwrap();
    value["assignments"]
        .as_object_mut()
        .unwrap()
        .insert("other".into(), roles);
    let roles = expected.assignments.runtimes.remove("cli").unwrap();
    expected.assignments.runtimes.insert("other".into(), roles);
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected),
        "unknown runtime preserved"
    );
    let (mut value, mut expected) = full_fixture();
    value["agentOverrides"]["agent"]["model"] = serde_json::json!("missing");
    expected.agent_overrides.get_mut("agent").unwrap().model = "missing".into();
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected),
        "unmatched override preserved"
    );
}

#[test]
fn validate_empty_catalog() {
    let mut policy = typed();
    policy.catalog.clear();
    policy.assignments.runtimes.clear();
    assert!(
        model_policy::validate_model_policy(&policy) == Ok(()),
        "empty catalog without references"
    );
}

#[test]
fn decode_nested_text_edges() {
    for text in ["", " "] {
        let (mut value, mut expected) = full_fixture();
        value["catalog"][0]["cli"] = serde_json::json!(text);
        expected.catalog[0].cli = text.into();
        assert!(
            model_policy::decode_model_policy(&json(value)) == Ok(expected),
            "catalog text preserved"
        );
        let (mut value, mut expected) = full_fixture();
        value["catalog"][0]["price"]["currency"] = serde_json::json!(text);
        expected.catalog[0].price.as_mut().unwrap().currency = text.into();
        assert!(
            model_policy::decode_model_policy(&json(value)) == Ok(expected),
            "price text preserved"
        );
        for pointer in [
            "/catalog/0/tier_evidence/source_ref",
            "/catalog/0/tier_override/reason",
            "/task_tier_map/provenance/actor",
        ] {
            let (mut value, _) = full_fixture();
            *value.pointer_mut(pointer).unwrap() = serde_json::json!(text);
            assert!(
                model_policy::decode_model_policy(&json(value))
                    == Err(err(
                        "policy_invalid",
                        "policy needs a catalog array and an assignments object"
                    )),
                "empty routing field refused"
            );
        }
        let (mut value, _) = full_fixture();
        value["task_tier_map"]["entries"]["review"] = serde_json::json!(text);
        assert!(
            model_policy::decode_model_policy(&json(value))
                == Err(err(
                    "policy_invalid",
                    "policy needs a catalog array and an assignments object"
                )),
            "empty tier refused"
        );
    }
}

#[test]
fn edge_full_valid_control() {
    let (value, expected) = full_fixture();
    assert!(
        model_policy::decode_model_policy(&json(value)) == Ok(expected.clone()),
        "full control"
    );
    assert!(
        model_policy::validate_model_policy(&expected) == Ok(()),
        "valid policy control"
    );
}

#[test]
fn edge_optional_valid_control() {
    assert!(
        model_policy::decode_model_policy(&json(basic())) == Ok(typed()),
        "optional control"
    );
}

#[test]
fn edge_validate_valid_control() {
    assert!(
        model_policy::validate_model_policy(&typed()) == Ok(()),
        "typed control"
    );
}

#[test]
fn edge_override_catalog_refusals() {
    let mut policy = typed();
    policy
        .agent_overrides
        .insert("a".into(), assignment("missing", None));
    assert!(
        model_policy::validate_model_policy(&policy)
            == Err(err(
                "model_not_in_catalog",
                "agentOverrides.a uses a model absent from the catalog"
            )),
        "override model"
    );
    let mut policy = typed();
    policy
        .agent_overrides
        .insert("a".into(), assignment("Model A", Some("low")));
    assert!(
        model_policy::validate_model_policy(&policy)
            == Err(err(
                "effort_not_in_model",
                "agentOverrides.a uses an unsupported effort"
            )),
        "override effort"
    );
}

#[test]
fn edge_revision_lower_bound() {
    for value in [0_u64, 1_u64] {
        let (mut policy, mut expected) = full_fixture();
        policy["revision"] = serde_json::json!(value);
        expected.revision = value;
        assert!(
            model_policy::decode_model_policy(&json(policy)) == Ok(expected),
            "revision bound"
        );
    }
    let (mut policy, _) = full_fixture();
    policy["revision"] = serde_json::json!(-1);
    assert!(
        model_policy::decode_model_policy(&json(policy))
            == Err(err(
                "policy_invalid",
                "policy needs a catalog array and an assignments object"
            )),
        "negative revision"
    );
}

#[test]
fn edge_price_lower_bound() {
    for value in [0.0_f64, 1.0_f64] {
        let (mut policy, mut expected) = full_fixture();
        policy["catalog"][0]["price"]["input_per_mtok"] = serde_json::json!(value);
        expected.catalog[0].price.as_mut().unwrap().input_per_mtok = value;
        assert!(
            model_policy::decode_model_policy(&json(policy)) == Ok(expected),
            "price bound"
        );
    }
    let (mut policy, _) = full_fixture();
    policy["catalog"][0]["price"]["input_per_mtok"] = serde_json::json!(-1);
    assert!(
        model_policy::decode_model_policy(&json(policy))
            == Err(err(
                "policy_invalid",
                "policy needs a catalog array and an assignments object"
            )),
        "negative price"
    );
}

#[test]
fn edge_role_effort_refusal() {
    let mut policy = typed();
    policy.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment("Model A", Some("low")));
    assert!(
        model_policy::validate_model_policy(&policy)
            == Err(err(
                "effort_not_in_model",
                "assignments.cli.worker uses an effort not allowed for the selected model"
            )),
        "role effort"
    );
}

#[test]
fn validate_refuses_invalid_price() {
    let (_, valid) = full_fixture();
    assert!(
        model_policy::validate_model_policy(&valid) == Ok(()),
        "valid control"
    );
    let mut bad = Vec::new();
    let mut policy = valid.clone();
    policy.catalog[0].price.as_mut().unwrap().currency.clear();
    bad.push(policy);
    for amount in [-1.0, f64::INFINITY, f64::NAN, 100_000.0] {
        let mut policy = valid.clone();
        policy.catalog[0].price.as_mut().unwrap().input_per_mtok = amount;
        bad.push(policy);
    }
    let mut policy = valid.clone();
    policy.catalog[0].price.as_mut().unwrap().output_per_mtok = -1.0;
    bad.push(policy);
    let mut policy = valid.clone();
    policy.catalog[0]
        .price
        .as_mut()
        .unwrap()
        .cached_input_per_mtok = Some(-1.0);
    bad.push(policy);
    for source in [
        "http://example.test",
        "https://user:pass@example.test",
        "https://example.test:bad",
        "https://[",
        "https://[]/",
        "https://[1:2:3:4:5:6:7:8:9]/",
        "https://[::1::2]/",
        "https://[::ffff:192.0.02.1]/",
        "https://256.0.0.1./",
        "https://256.0.0.1/",
        "https://1.2.3.4.5/",
        "https://0x100000000/",
        "https://0x10000000000000000/",
        "https://1.2.3.08/",
        "https://",
        "https://:443/",
        "https://exa mple.test/",
        "https://exa<mple.test/",
        "https://user@example.test/",
        "https://example.test:65536/",
        "https://user:pass@example.test/",
        "https://%zz.test/",
    ] {
        let mut policy = valid.clone();
        policy.catalog[0].price.as_mut().unwrap().source = source.into();
        bad.push(policy);
    }
    let mut policy = valid.clone();
    policy.catalog[0].price.as_mut().unwrap().fetched_at = "bad".into();
    bad.push(policy);
    let mut free = valid.clone();
    free.catalog[0].price.as_mut().unwrap().verified = PriceVerified::FreeRoute;
    assert!(
        model_policy::validate_model_policy(&free) == Ok(()),
        "free route control"
    );
    free.catalog[0].price.as_mut().unwrap().source = " ".into();
    bad.push(free);
    for policy in bad {
        assert!(
            model_policy::validate_model_policy(&policy)
                == Err(err(
                    "catalog_entry_invalid",
                    "each catalog entry needs cli, model and efforts; cliId and price are optional"
                )),
            "invalid price"
        );
    }
    for source in [
        "https://example.test/prices",
        "https://example.test./prices",
        "https://255.0.0.1./",
        "https://192.0.2.1/",
        "https://0x7f.1/",
        "https://example.1a/",
        "https://1.example/",
        "https://example.test/path with space",
        "https://example.test/%zz\n",
        "https://example..test/",
        "https://@example.test/",
        "https://:@example.test/",
        "https://exa\tmple.test/",
        "https://example.test\\path with space",
        "https://example.test:8443/p?q=1#f",
        "https://[2001:db8::1]/p",
        "https://[::ffff:192.0.2.1]/",
        "https://[::ffff:0.0.0.0]/",
        "https://[::1]/",
        "https://example.test:/p",
    ] {
        let mut policy = valid.clone();
        policy.catalog[0].price.as_mut().unwrap().source = source.into();
        assert!(
            model_policy::validate_model_policy(&policy) == Ok(()),
            "valid price source"
        );
    }
    let mut policy = valid.clone();
    policy.catalog[0].price.as_mut().unwrap().input_per_mtok = 99_999.99;
    assert!(
        model_policy::validate_model_policy(&policy) == Ok(()),
        "below cap"
    );
    let mut policy = valid.clone();
    policy.catalog[0].price.as_mut().unwrap().fetched_at = "2024-01-01T12:34:56+02:00".into();
    assert!(
        model_policy::validate_model_policy(&policy) == Ok(()),
        "offset timestamp"
    );
    assert!(
        valid.catalog[0]
            .price
            .as_ref()
            .unwrap()
            .cached_input_per_mtok
            .is_none(),
        "null cache"
    );
    let (mut value, _) = full_fixture();
    value["catalog"][0]["price"]["verified"] = serde_json::json!("other");
    assert!(
        model_policy::decode_model_policy(&json(value))
            == Err(err(
                "policy_invalid",
                "policy needs a catalog array and an assignments object"
            )),
        "unknown verified"
    );
}

#[test]
fn decode_refuses_invalid_routing_fields() {
    for pointer in [
        "/catalog/0/tier_evidence/source_ref",
        "/catalog/0/tier_evidence/rule",
        "/catalog/0/tier_evidence/version",
        "/catalog/0/tier_override/event_id",
        "/task_tier_map/provenance/event_id",
    ] {
        for text in ["", " ", "bad\u{0000}id"] {
            let (mut value, _) = full_fixture();
            *value.pointer_mut(pointer).unwrap() = serde_json::json!(text);
            assert!(
                model_policy::decode_model_policy(&json(value))
                    == Err(err(
                        "policy_invalid",
                        "policy needs a catalog array and an assignments object"
                    )),
                "invalid routing id"
            );
        }
        let (mut value, _) = full_fixture();
        *value.pointer_mut(pointer).unwrap() = serde_json::json!("a".repeat(257));
        assert!(
            model_policy::decode_model_policy(&json(value))
                == Err(err(
                    "policy_invalid",
                    "policy needs a catalog array and an assignments object"
                )),
            "oversized routing id"
        );
    }
    for pointer in [
        "/catalog/0/tier_override/actor",
        "/task_tier_map/provenance/actor",
    ] {
        let (mut value, _) = full_fixture();
        *value.pointer_mut(pointer).unwrap() = serde_json::json!("agent:a");
        assert!(
            model_policy::decode_model_policy(&json(value))
                == Err(err(
                    "policy_invalid",
                    "policy needs a catalog array and an assignments object"
                )),
            "nonhuman actor"
        );
    }
    for pointer in [
        "/catalog/0/tier_override/policy_revision",
        "/task_tier_map/provenance/policy_revision",
    ] {
        let (mut value, _) = full_fixture();
        *value.pointer_mut(pointer).unwrap() = serde_json::json!(9_007_199_254_740_992_u64);
        assert!(
            model_policy::decode_model_policy(&json(value))
                == Err(err(
                    "policy_invalid",
                    "policy needs a catalog array and an assignments object"
                )),
            "routing revision overflow"
        );
    }
}

#[test]
fn edge_price_source_urls() {
    let (_, valid) = full_fixture();
    for source in [
        "https://example.test:bad",
        "https://[",
        "https://[]/",
        "https://[1:2:3:4:5:6:7:8:9]/",
        "https://[::1::2]/",
        "https://[::ffff:192.0.02.1]/",
        "https://256.0.0.1./",
        "https://256.0.0.1/",
        "https://1.2.3.4.5/",
        "https://0x100000000/",
        "https://0x10000000000000000/",
        "https://1.2.3.08/",
        "https://",
        "https://:443/",
        "https://exa mple.test/",
        "https://exa<mple.test/",
        "https://user@example.test/",
        "https://example.test:65536/",
        "https://user:pass@example.test/",
    ] {
        let mut policy = valid.clone();
        policy.catalog[0].price.as_mut().unwrap().source = source.into();
        assert!(
            model_policy::validate_model_policy(&policy)
                == Err(err(
                    "catalog_entry_invalid",
                    "each catalog entry needs cli, model and efforts; cliId and price are optional"
                )),
            "invalid source"
        );
    }
    for source in [
        "https://example.test/prices",
        "https://example.test./prices",
        "https://255.0.0.1./",
        "https://192.0.2.1/",
        "https://0x7f.1/",
        "https://example.1a/",
        "https://1.example/",
        "https://example.test/path with space",
        "https://example.test/%zz\n",
        "https://example..test/",
        "https://@example.test/",
        "https://:@example.test/",
        "https://exa\tmple.test/",
        "https://example.test\\path with space",
        "https://example.test:8443/p?q=1#f",
        "https://[2001:db8::1]/p",
        "https://[::ffff:192.0.2.1]/",
        "https://[::ffff:0.0.0.0]/",
        "https://[::1]/",
        "https://example.test:/p",
    ] {
        let mut policy = valid.clone();
        policy.catalog[0].price.as_mut().unwrap().source = source.into();
        assert!(
            model_policy::validate_model_policy(&policy) == Ok(()),
            "valid source"
        );
    }
}

const SECRET_MODEL: &str = "__SYNTHETICSECRET__";
const SECRET_EFFORT: &str = "__SYNTHETICEFFORT__";

fn assert_redacted(error: &WeftonError, reason: &str, field: &str) {
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains(field),
        "refusal names the assignment field"
    );
    assert!(
        !error.message.contains(SECRET_MODEL),
        "assignment model echoed in error message"
    );
    assert!(
        !error.message.contains(SECRET_EFFORT),
        "assignment effort echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET_MODEL),
        "assignment model echoed in error debug"
    );
    assert!(
        !format!("{error:?}").contains(SECRET_EFFORT),
        "assignment effort echoed in error debug"
    );
    assert!(
        matches!(
            error.details.get("reason"),
            Some(JsonValue::String(text)) if text == reason
        ),
        "refusal carries its reason"
    );
}

#[test]
fn policy_unknown_assignment_model_redacted() {
    let mut p = typed();
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment(SECRET_MODEL, None));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "model_not_in_catalog", "assignments.cli.worker");
    assert!(
        error.message.contains("valid names: Model A"),
        "catalog hint kept"
    );
}

#[test]
fn policy_unsupported_assignment_effort_redacted() {
    let mut p = typed();
    p.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment("Model A", Some(SECRET_EFFORT)));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "effort_not_in_model", "assignments.cli.worker");
}

#[test]
fn policy_ambiguous_assignment_model_redacted() {
    let mut p = typed();
    p.catalog.push(CatalogEntry {
        cli: "cli".into(),
        model: "SyntheticSecret".into(),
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
    });
    p.catalog[0].model = "syntheticsecret".into();
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment(SECRET_MODEL, None));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "model_ambiguous", "assignments.cli.worker");
}

#[test]
fn policy_effort_with_poisoned_catalog_model_redacted() {
    let mut p = typed();
    p.catalog[0].model = SECRET_MODEL.into();
    p.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment(SECRET_MODEL, Some(SECRET_EFFORT)));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "effort_not_in_model", "assignments.cli.worker");
    assert!(
        error
            .message
            .contains("uses an effort not allowed for the selected model"),
        "poisoned catalog model withheld"
    );
}

#[test]
fn policy_effort_with_alias_selected_poisoned_catalog_redacted() {
    let mut p = typed();
    p.catalog[0].model = SECRET_MODEL.into();
    p.catalog[0].cli_id = Some("a".into());
    p.assignments.runtimes.get_mut("cli").unwrap().worker =
        Some(assignment("a", Some(SECRET_MODEL)));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "effort_not_in_model", "assignments.cli.worker");
    assert!(
        error
            .message
            .contains("uses an effort not allowed for the selected model"),
        "alias-selected catalog model withheld"
    );
}

#[test]
fn policy_ambiguous_with_poisoned_entry_redacted() {
    let mut p = typed();
    p.catalog[0].model = SECRET_MODEL.into();
    p.catalog.push(CatalogEntry {
        cli: "cli".into(),
        model: "SYNTHETICSECRET".into(),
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
    });
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment(SECRET_MODEL, None));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "model_ambiguous", "assignments.cli.worker");
    assert!(
        error.message.contains("cli SYNTHETICSECRET"),
        "benign colliding entry kept"
    );
}

#[test]
fn policy_duplicate_with_poisoned_catalog_redacted() {
    let mut p = typed();
    p.catalog[0].model = SECRET_MODEL.into();
    p.catalog.push(p.catalog[0].clone());
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "catalog_duplicate", "catalog");
    assert!(
        error.message.contains("catalog lists an entry twice"),
        "duplicate refusal stays static"
    );
}

#[test]
fn policy_unknown_with_poisoned_names_redacted() {
    let mut p = typed();
    p.catalog[0].model = "x-__SYNTHETICSECRET__".into();
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment(SECRET_MODEL, None));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_redacted(&error, "model_not_in_catalog", "assignments.cli.worker");
    assert!(
        error.message.contains("valid names: none"),
        "poisoned valid name withheld"
    );
}
