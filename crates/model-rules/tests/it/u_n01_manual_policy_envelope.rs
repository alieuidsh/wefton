use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{
    CatalogEntry, ModelAssignment, ModelAssignments, ModelPolicy, RoleAssignments,
    decode_model_policy, validate_model_policy,
};

fn json(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(v) => JsonValue::Bool(v),
        serde_json::Value::Number(v) => {
            JsonValue::Number(JsonNumber::Unsigned(v.as_u64().unwrap()))
        }
        serde_json::Value::String(v) => JsonValue::String(v),
        serde_json::Value::Array(v) => JsonValue::Array(v.into_iter().map(json).collect()),
        serde_json::Value::Object(v) => {
            JsonValue::Object(v.into_iter().map(|(k, v)| (k, json(v))).collect())
        }
    }
}

fn base() -> serde_json::Value {
    serde_json::json!({
        "catalog": [{"cli": "runtime-a", "model": "model-a", "efforts": ["high"],
                     "cliId": "model-a"}],
        "assignments": {"leader": null, "runtime-a": {"leader": null,
            "worker": {"model": "model-a", "effort": "high"}, "reviewer": null}},
        "agentOverrides": {"agent-a": {"model": "model-a", "effort": "high"}},
        "revision": 8
    })
}

fn expected() -> ModelPolicy {
    let cell = ModelAssignment {
        model: "model-a".into(),
        effort: Some("high".into()),
    };
    ModelPolicy {
        catalog: vec![CatalogEntry {
            cli: "runtime-a".into(),
            model: "model-a".into(),
            efforts: vec!["high".into()],
            cli_id: Some("model-a".into()),
            price: None,
            effort_multipliers: None,
            tier_evidence: None,
            tier_override: None,
            available: None,
            discovery_source: None,
            raw_ids: vec![],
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
                "runtime-a".into(),
                RoleAssignments {
                    leader: None,
                    worker: Some(cell.clone()),
                    reviewer: None,
                },
            )]),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::from([("agent-a".into(), cell)]),
        task_tier_map: None,
        revision: 8,
        allowed_models: vec![],
        denied_models: vec![],
    }
}

fn decode(value: serde_json::Value) -> Result<ModelPolicy, WeftonError> {
    decode_model_policy(&json(value))
}

fn envelope(value: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"value": value, "source_kind": "human", "source_ref": "audit-a",
        "date": "2026-01-01T00:00:00.000Z", "verified": true})
}

fn metadata() -> serde_json::Value {
    serde_json::json!({"available": true, "discovery_source": "last_good",
        "raw_ids": ["model-a-high"], "tier_provenance": envelope(serde_json::json!("high")),
        "price_provenance": {"input_price": envelope(serde_json::json!(1)),
            "output_price": envelope(serde_json::json!(2)), "currency": "USD"},
        "usage_provenance": envelope(serde_json::json!(3)),
        "research_state": {"version": 1, "task_id": "task-a", "status": "complete",
            "started_at": "2026-01-01T00:00:00.000Z", "deadline": "2026-01-01T00:01:00.000Z",
            "max_calls": 10, "calls_used": 2, "proposal_ref": null, "notice_key": null}})
}

fn enriched() -> serde_json::Value {
    let mut value = base();
    for (key, item) in metadata().as_object().unwrap() {
        value["catalog"][0][key] = item.clone();
    }
    value
}

fn error(value: serde_json::Value, reason: &str, message: &str, key: Option<&str>) {
    let err = decode(value).unwrap_err();
    assert!(err.code == ErrorCode::InvalidInput, "error code");
    assert!(
        err.details.get("reason") == Some(&JsonValue::String(reason.into())),
        "reason"
    );
    assert!(err.message == message, "message");
    assert!(
        err.details.get("key") == key.map(|s| JsonValue::String(s.into())).as_ref(),
        "key"
    );
}

#[test]
fn base_and_absent_fields() {
    let got = decode(base()).unwrap();
    assert!(got == expected(), "base policy and absent metadata");
    assert!(validate_model_policy(&got) == Ok(()), "base validates");
}

#[test]
fn supplied_metadata_preserved() {
    let got = decode(enriched()).unwrap();
    let mut want = expected();
    let row = want.catalog.first_mut().unwrap();
    let meta = metadata();
    row.available = Some(true);
    row.discovery_source = Some("last_good".into());
    row.raw_ids = vec!["model-a-high".into()];
    row.tier_provenance = Some(json(meta["tier_provenance"].clone()));
    row.price_provenance = Some(json(meta["price_provenance"].clone()));
    row.usage_provenance = Some(json(meta["usage_provenance"].clone()));
    row.research_state = Some(json(meta["research_state"].clone()));
    assert!(got == want, "metadata retained");
    assert!(
        validate_model_policy(&got) == Ok(()),
        "enriched policy validates"
    );
}

#[test]
fn restrictions_preserved() {
    let mut input = base();
    input["allowed_models"] = serde_json::json!(["runtime-a/model-a"]);
    input["denied_models"] = serde_json::json!(["runtime-a/model-a"]);
    let got = decode(input).unwrap();
    let mut want = expected();
    want.allowed_models = vec!["runtime-a/model-a".into()];
    want.denied_models = vec!["runtime-a/model-a".into()];
    assert!(got == want, "both lists retained");
    assert!(
        validate_model_policy(&got) == Ok(()),
        "restrictions validate"
    );
}

#[test]
fn malformed_policy_fields() {
    let mut revision = base();
    revision["revision"] = serde_json::json!("8");
    let mut unknown = base();
    unknown["catalog"][0]["surprise"] = serde_json::json!(1);
    let mut available = base();
    available["catalog"][0]["available"] = serde_json::json!("true");
    let mut research = enriched();
    research["catalog"][0]["research_state"]["status"] = serde_json::json!("unknown");
    let mut timestamp = enriched();
    timestamp["catalog"][0]["research_state"]["deadline"] = serde_json::json!("bad");
    let mut provenance = enriched();
    provenance["catalog"][0]["tier_provenance"]["verified"] = serde_json::json!("yes");
    let cases = [
        revision, unknown, available, research, timestamp, provenance,
    ];
    assert!(cases.len() == 6, "case count");
    for (index, input) in cases.into_iter().enumerate() {
        let message = if index == 1 {
            "unknown key in model policy: surprise"
        } else {
            "policy needs a catalog array and an assignments object"
        };
        error(input, "policy_invalid", message, None);
    }
}

#[test]
fn malformed_restrictions() {
    let mut wildcard = base();
    wildcard["allowed_models"] = serde_json::json!(["runtime-a/*"]);
    let mut duplicate = base();
    duplicate["denied_models"] = serde_json::json!(["runtime-a/model-a", "runtime-a/model-a"]);
    let mut container = base();
    container["allowed_models"] = serde_json::json!({});
    let cases = [
        (wildcard, "allowed_models", 0),
        (duplicate, "denied_models", 1),
        (container, "allowed_models", 0),
    ];
    assert!(cases.len() == 3, "case count");
    for (input, key, index) in cases {
        error(
            input,
            "limits_invalid",
            &format!("{key} member at index {index} is invalid"),
            Some(key),
        );
    }
}

#[test]
fn additive_tiers() {
    use wefton_feature_ports::model_choice::{
        Tier, TierConfidence, TierEvidence, TierEvidenceSource, TierOverride,
    };
    let cases = [
        ("top", Tier::Top),
        ("high", Tier::High),
        ("mid", Tier::Mid),
        ("low", Tier::Low),
        ("working", Tier::Working),
        ("light", Tier::Light),
    ];
    assert!(cases.len() == 6, "case count");
    for (name, tier) in cases {
        let mut input = base();
        input["catalog"][0]["tier_override"] = serde_json::json!({"tier": name,
            "actor": "human:agent-a", "changed_at": "2026-01-01T00:00:00.000Z",
            "reason": "test", "policy_revision": 8, "event_id": "event-a"});
        input["catalog"][0]["tier_evidence"] = serde_json::json!({"tier": name,
            "source": "registry", "source_ref": "ref-a", "observed_at": "2026-01-01T00:00:00.000Z",
            "revised_at": "2026-01-01T00:00:00.000Z", "rule": "rule-a", "version": "1",
            "confidence": "curated"});
        let got = decode(input).unwrap();
        let mut want = expected();
        let row = want.catalog.first_mut().unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
        row.tier_override = Some(TierOverride {
            tier: tier.clone(),
            actor: "human:agent-a".into(),
            changed_at: time,
            reason: "test".into(),
            policy_revision: 8,
            event_id: "event-a".into(),
        });
        row.tier_evidence = Some(TierEvidence {
            tier,
            source: TierEvidenceSource::Registry,
            source_ref: "ref-a".into(),
            observed_at: time,
            revised_at: time,
            rule: "rule-a".into(),
            version: "1".into(),
            confidence: TierConfidence::Curated,
        });
        assert!(
            got == want,
            "complete policy with tier evidence and override"
        );
    }
}

#[test]
fn unknown_tier_refused() {
    let mut input = base();
    input["catalog"][0]["tier_override"] = serde_json::json!({"tier": "other",
        "actor": "human:agent-a", "changed_at": "2026-01-01T00:00:00.000Z",
        "reason": "test", "policy_revision": 8, "event_id": "event-a"});
    let mut control = input.clone();
    control["catalog"][0]["tier_override"]["tier"] = serde_json::json!("high");
    let mut expected_control = expected();
    expected_control.catalog.first_mut().unwrap().tier_override =
        Some(wefton_feature_ports::model_choice::TierOverride {
            tier: wefton_feature_ports::model_choice::Tier::High,
            actor: "human:agent-a".into(),
            changed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600),
            reason: "test".into(),
            policy_revision: 8,
            event_id: "event-a".into(),
        });
    assert!(decode(control) == Ok(expected_control), "valid control");
    let want = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "policy needs a catalog array and an assignments object".into(),
        details: [("reason".into(), JsonValue::String("policy_invalid".into()))]
            .into_iter()
            .collect(),
    };
    assert!(decode(input) == Err(want), "unknown tier refused");
}

#[test]
fn price_and_multipliers_preserved() {
    use wefton_model_rules::prices::{ModelPrice, PriceVerified};
    let mut input = base();
    input["catalog"][0]["effort_multipliers"] = serde_json::json!({"high": 2});
    input["catalog"][0]["price"] = serde_json::json!({"input_per_mtok": 1,
        "cached_input_per_mtok": null, "output_per_mtok": 2, "currency": "USD",
        "source": "https://example.com/price", "fetched_at": "2026-01-01",
        "verified": true});
    let got = decode(input).unwrap();
    let mut want = expected();
    let row = want.catalog.first_mut().unwrap();
    row.effort_multipliers = Some(BTreeMap::from([("high".into(), 2.0)]));
    row.price = Some(ModelPrice {
        input_per_mtok: 1.0,
        cached_input_per_mtok: None,
        output_per_mtok: 2.0,
        currency: "USD".into(),
        source: "https://example.com/price".into(),
        fetched_at: "2026-01-01".into(),
        verified: PriceVerified::Yes,
    });
    assert!(got == want, "price and multipliers retained");
    assert!(
        validate_model_policy(&got) == Ok(()),
        "priced policy validates"
    );
}

fn expected_enriched(meta: &serde_json::Value) -> ModelPolicy {
    let mut want = expected();
    let row = want.catalog.first_mut().unwrap();
    row.available = Some(true);
    row.discovery_source = Some("last_good".into());
    row.raw_ids = vec!["model-a-high".into()];
    row.tier_provenance = Some(json(meta["tier_provenance"].clone()));
    row.price_provenance = Some(json(meta["price_provenance"].clone()));
    row.usage_provenance = Some(json(meta["usage_provenance"].clone()));
    row.research_state = Some(json(meta["research_state"].clone()));
    want
}

fn malformed_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "policy needs a catalog array and an assignments object".into(),
        details: [("reason".into(), JsonValue::String("policy_invalid".into()))]
            .into_iter()
            .collect(),
    }
}

#[test]
fn deep_metadata_refused() {
    let mut input = json(enriched());
    assert!(
        decode_model_policy(&input) == Ok(expected_enriched(&metadata())),
        "valid control"
    );
    let mut nested = JsonValue::Null;
    for _ in 0..80 {
        nested = JsonValue::Array(vec![nested]);
    }
    if let JsonValue::Object(root) = &mut input
        && let Some(JsonValue::Array(catalog)) = root.get_mut("catalog")
        && let Some(JsonValue::Object(row)) = catalog.first_mut()
        && let Some(JsonValue::Object(provenance)) = row.get_mut("tier_provenance")
    {
        provenance.insert("value".into(), nested);
    }
    assert!(
        decode_model_policy(&input) == Err(malformed_error()),
        "deep metadata refused"
    );
}

#[test]
fn envelope_nested_cases() {
    for (name, mid, key, value, message) in [
        (
            "invalid_provenance_source_kind",
            "tier_provenance",
            "source_kind",
            serde_json::json!("other"),
            "invalid source kind",
        ),
        (
            "blank_provenance_source_ref",
            "tier_provenance",
            "source_ref",
            serde_json::json!("   "),
            "blank source reference",
        ),
        (
            "invalid_research_version",
            "research_state",
            "version",
            serde_json::json!("1"),
            "invalid research version",
        ),
        (
            "invalid_research_task_id",
            "research_state",
            "task_id",
            serde_json::json!(7),
            "invalid task id",
        ),
        (
            "invalid_research_notice_key",
            "research_state",
            "notice_key",
            serde_json::json!(7),
            "invalid notice key",
        ),
        (
            "invalid_provenance_date",
            "tier_provenance",
            "date",
            serde_json::json!("bad"),
            "exact refusal",
        ),
        (
            "invalid_research_started_at",
            "research_state",
            "started_at",
            serde_json::json!("bad"),
            "exact refusal",
        ),
        (
            "invalid_research_proposal_ref",
            "research_state",
            "proposal_ref",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_provenance_extra_field",
            "tier_provenance",
            "extra",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_provenance_verified",
            "tier_provenance",
            "verified",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_price_provenance_extra_field",
            "price_provenance",
            "extra",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_price_input_envelope",
            "price_provenance",
            "input_price",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_price_output_envelope",
            "price_provenance",
            "output_price",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_price_currency",
            "price_provenance",
            "currency",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_research_extra_field",
            "research_state",
            "extra",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_research_status",
            "research_state",
            "status",
            serde_json::json!("other"),
            "exact refusal",
        ),
        (
            "invalid_research_deadline",
            "research_state",
            "deadline",
            serde_json::json!("bad"),
            "exact refusal",
        ),
        (
            "invalid_research_version_number",
            "research_state",
            "version",
            serde_json::json!(2),
            "exact refusal",
        ),
        (
            "invalid_max_calls_type",
            "research_state",
            "max_calls",
            serde_json::json!("bad"),
            "exact refusal",
        ),
        (
            "invalid_calls_used_type",
            "research_state",
            "calls_used",
            serde_json::json!("bad"),
            "exact refusal",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut input = enriched();
        assert!(
            decode(input.clone()) == Ok(expected_enriched(&metadata())),
            "valid control"
        );
        input["catalog"][0][mid][key] = value;
        assert!(
            decode(input) == Err(malformed_error()),
            "case {name}: {message}"
        );
    }
}

#[test]
fn max_calls_below_limit() {
    let mut input = enriched();
    let mut meta = metadata();
    meta["research_state"]["max_calls"] = serde_json::json!(u32::MAX - 1);
    input["catalog"][0]["research_state"] = meta["research_state"].clone();
    assert!(
        decode(input) == Ok(expected_enriched(&meta)),
        "max calls below limit"
    );
}

#[test]
fn max_calls_at_limit() {
    let mut input = enriched();
    let mut meta = metadata();
    meta["research_state"]["max_calls"] = serde_json::json!(u32::MAX);
    input["catalog"][0]["research_state"] = meta["research_state"].clone();
    assert!(
        decode(input) == Ok(expected_enriched(&meta)),
        "max calls at limit"
    );
}

#[test]
fn max_calls_above_limit() {
    let mut input = enriched();
    input["catalog"][0]["research_state"]["max_calls"] = serde_json::json!(u64::from(u32::MAX) + 1);
    assert!(
        decode(input) == Err(malformed_error()),
        "max calls above limit"
    );
}

#[test]
fn calls_used_at_limit() {
    let mut input = enriched();
    let mut meta = metadata();
    meta["research_state"]["calls_used"] = serde_json::json!(u32::MAX);
    input["catalog"][0]["research_state"] = meta["research_state"].clone();
    assert!(
        decode(input) == Ok(expected_enriched(&meta)),
        "calls used at limit"
    );
}

#[test]
fn calls_used_above_limit() {
    let mut input = enriched();
    input["catalog"][0]["research_state"]["calls_used"] =
        serde_json::json!(u64::from(u32::MAX) + 1);
    assert!(
        decode(input) == Err(malformed_error()),
        "calls used above limit"
    );
}

#[test]
fn unicode_source_reference() {
    let mut input = enriched();
    let mut meta = metadata();
    meta["tier_provenance"]["source_ref"] = serde_json::json!("audit-é");
    input["catalog"][0]["tier_provenance"] = meta["tier_provenance"].clone();
    assert!(
        decode(input) == Ok(expected_enriched(&meta)),
        "unicode reference"
    );
}

#[test]
fn empty_source_reference() {
    let mut input = enriched();
    input["catalog"][0]["tier_provenance"]["source_ref"] = serde_json::json!("");
    assert!(
        decode(input) == Err(malformed_error()),
        "empty source reference"
    );
}

#[test]
fn envelope_top_level_cases() {
    for (name, key, value, message) in [
        (
            "invalid_provenance_container",
            "tier_provenance",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_price_provenance_container",
            "price_provenance",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_research_container",
            "research_state",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_metadata_available",
            "available",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_metadata_discovery_source",
            "discovery_source",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_metadata_raw_ids_container",
            "raw_ids",
            serde_json::json!(7),
            "exact refusal",
        ),
        (
            "invalid_usage_provenance_container",
            "usage_provenance",
            serde_json::json!(7),
            "exact refusal",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut input = enriched();
        assert!(
            decode(input.clone()) == Ok(expected_enriched(&metadata())),
            "valid control"
        );
        input["catalog"][0][key] = value;
        assert!(
            decode(input) == Err(malformed_error()),
            "case {name}: {message}"
        );
    }
}

#[test]
fn invalid_metadata_raw_id() {
    let mut input = enriched();
    assert!(
        decode(input.clone()) == Ok(expected_enriched(&metadata())),
        "valid control"
    );
    input["catalog"][0]["raw_ids"][0] = serde_json::json!(7);
    assert!(decode(input) == Err(malformed_error()), "exact refusal");
}

#[test]
fn signed_call_counts_refused() {
    let cases = [
        ("max_calls", JsonNumber::Signed(-1)),
        ("calls_used", JsonNumber::Signed(-1)),
        ("max_calls", JsonNumber::Signed(i64::from(u32::MAX) + 1)),
        ("calls_used", JsonNumber::Signed(i64::from(u32::MAX) + 1)),
        ("max_calls", JsonNumber::Unsigned(u64::from(u32::MAX) + 1)),
        ("calls_used", JsonNumber::Unsigned(u64::from(u32::MAX) + 1)),
    ];
    assert!(cases.len() == 6, "case count");
    for (key, number) in cases {
        let mut input = json(enriched());
        assert!(
            decode_model_policy(&input) == Ok(expected_enriched(&metadata())),
            "valid control"
        );
        if let JsonValue::Object(root) = &mut input
            && let Some(JsonValue::Array(catalog)) = root.get_mut("catalog")
            && let Some(JsonValue::Object(row)) = catalog.first_mut()
            && let Some(JsonValue::Object(research)) = row.get_mut("research_state")
        {
            research.insert(key.into(), JsonValue::Number(number));
        }
        assert!(
            decode_model_policy(&input) == Err(malformed_error()),
            "exact refusal"
        );
    }
}

#[test]
fn invalid_evidence_tier() {
    use wefton_feature_ports::model_choice::{
        Tier, TierConfidence, TierEvidence, TierEvidenceSource,
    };
    let mut input = base();
    input["catalog"][0]["tier_evidence"] = serde_json::json!({"tier": "high",
        "source": "registry", "source_ref": "ref-a", "observed_at": "2026-01-01T00:00:00.000Z",
        "revised_at": "2026-01-01T00:00:00.000Z", "rule": "rule-a", "version": "1",
        "confidence": "curated"});
    input["catalog"][0]["tier_override"] = serde_json::json!({"tier": "high",
        "actor": "human:agent-a", "changed_at": "2026-01-01T00:00:00.000Z",
        "reason": "test", "policy_revision": 8, "event_id": "event-a"});
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
    let mut want = expected();
    want.catalog.first_mut().unwrap().tier_evidence = Some(TierEvidence {
        tier: Tier::High,
        source: TierEvidenceSource::Registry,
        source_ref: "ref-a".into(),
        observed_at: time,
        revised_at: time,
        rule: "rule-a".into(),
        version: "1".into(),
        confidence: TierConfidence::Curated,
    });
    want.catalog.first_mut().unwrap().tier_override =
        Some(wefton_feature_ports::model_choice::TierOverride {
            tier: Tier::High,
            actor: "human:agent-a".into(),
            changed_at: time,
            reason: "test".into(),
            policy_revision: 8,
            event_id: "event-a".into(),
        });
    assert!(decode(input.clone()) == Ok(want), "valid control");
    input["catalog"][0]["tier_evidence"]["tier"] = serde_json::json!("other");
    assert!(decode(input) == Err(malformed_error()), "exact refusal");
}

#[test]
fn deep_price_envelope_refused() {
    let mut input = json(enriched());
    assert!(
        decode_model_policy(&input) == Ok(expected_enriched(&metadata())),
        "valid control"
    );
    let mut nested = JsonValue::Null;
    for _ in 0..80 {
        nested = JsonValue::Array(vec![nested]);
    }
    if let JsonValue::Object(root) = &mut input
        && let Some(JsonValue::Array(catalog)) = root.get_mut("catalog")
        && let Some(JsonValue::Object(row)) = catalog.first_mut()
        && let Some(JsonValue::Object(price)) = row.get_mut("price_provenance")
        && let Some(JsonValue::Object(envelope)) = price.get_mut("input_price")
    {
        envelope.insert("value".into(), nested);
    }
    assert!(
        decode_model_policy(&input) == Err(malformed_error()),
        "exact refusal"
    );
}

#[test]
fn deep_research_member_refused() {
    let mut input = json(enriched());
    assert!(
        decode_model_policy(&input) == Ok(expected_enriched(&metadata())),
        "valid control"
    );
    let mut nested = JsonValue::Null;
    for _ in 0..80 {
        nested = JsonValue::Array(vec![nested]);
    }
    if let JsonValue::Object(root) = &mut input
        && let Some(JsonValue::Array(catalog)) = root.get_mut("catalog")
        && let Some(JsonValue::Object(row)) = catalog.first_mut()
        && let Some(JsonValue::Object(research)) = row.get_mut("research_state")
    {
        research.insert("task_id".into(), nested);
    }
    assert!(
        decode_model_policy(&input) == Err(malformed_error()),
        "deep research member refused"
    );
}

#[test]
fn accepted_metadata_alternatives() {
    let cases = [
        ("row", "tier_provenance", serde_json::Value::Null),
        ("row", "price_provenance", serde_json::Value::Null),
        ("row", "usage_provenance", serde_json::Value::Null),
        ("row", "research_state", serde_json::Value::Null),
        ("row", "available", serde_json::Value::Null),
        ("row", "discovery_source", serde_json::Value::Null),
        ("row", "available", serde_json::json!(false)),
        ("row", "discovery_source", serde_json::json!("")),
        ("row", "raw_ids", serde_json::json!([])),
        ("tier_provenance", "verified", serde_json::json!(false)),
        ("tier_provenance", "value", serde_json::Value::Null),
        (
            "tier_provenance",
            "source_kind",
            serde_json::json!("shipped"),
        ),
        (
            "tier_provenance",
            "source_kind",
            serde_json::json!("researched"),
        ),
        (
            "tier_provenance",
            "source_kind",
            serde_json::json!("ledger"),
        ),
        ("research_state", "status", serde_json::json!("pending")),
        ("research_state", "status", serde_json::json!("running")),
        ("research_state", "status", serde_json::json!("failed")),
        ("research_state", "proposal_ref", serde_json::json!("ref-a")),
        (
            "research_state",
            "notice_key",
            serde_json::json!("notice-a"),
        ),
        ("signed", "version", serde_json::json!(1)),
        ("signed", "max_calls", serde_json::json!(0)),
        ("signed", "calls_used", serde_json::json!(7)),
    ];
    assert!(cases.len() == 22, "case count");
    for (index, (group, field, value)) in cases.into_iter().enumerate() {
        let mut input = enriched();
        let mut meta = metadata();
        if group == "row" {
            input["catalog"][0][field] = value.clone();
            meta[field] = value.clone();
        } else if group != "signed" {
            input["catalog"][0][group][field] = value.clone();
            meta[group][field] = value.clone();
        }
        let mut want = expected_enriched(&meta);
        if group == "row" {
            let row = want.catalog.first_mut().unwrap();
            match field {
                "tier_provenance" => row.tier_provenance = None,
                "price_provenance" => row.price_provenance = None,
                "usage_provenance" => row.usage_provenance = None,
                "research_state" => row.research_state = None,
                "available" => row.available = value.as_bool(),
                "discovery_source" => row.discovery_source = value.as_str().map(str::to_owned),
                "raw_ids" => row.raw_ids = vec![],
                _ => {}
            }
        }
        let mut input = json(input);
        if group == "signed"
            && let JsonValue::Object(root) = &mut input
            && let Some(JsonValue::Array(catalog)) = root.get_mut("catalog")
            && let Some(JsonValue::Object(row)) = catalog.first_mut()
            && let Some(JsonValue::Object(research)) = row.get_mut("research_state")
            && let Some(JsonValue::Object(expected)) =
                want.catalog.first_mut().unwrap().research_state.as_mut()
        {
            let number = JsonValue::Number(JsonNumber::Signed(value.as_i64().unwrap()));
            research.insert(field.into(), number.clone());
            expected.insert(field.into(), number);
        }
        let got = decode_model_policy(&input);
        assert!(
            got == Ok(want),
            "accepted metadata alternative at index {index}"
        );
    }
}
