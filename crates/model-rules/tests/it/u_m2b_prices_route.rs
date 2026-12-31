use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::CatalogEntry;
use wefton_model_rules::prices::{
    ModelPrice, PriceVerified, price_for_model, price_keys, valid_price, validate_price,
};
use wefton_model_rules::route_rules::{
    ApiRoute, ApiRouteInput, api_route_configured, validate_api_route_clear,
    validate_api_route_input,
};

fn error(kind: &str) -> WeftonError {
    let (reason, message, field) = match kind {
        "price" => ("catalog_entry_invalid", "price is invalid", None),
        "actor" => (
            "api_route_actor_required",
            "api-route writes need --actor human:<name>",
            None,
        ),
        "required" => (
            "api_route_provider_model_required",
            "api-route set needs --provider <id> and --model <id>",
            None,
        ),
        "conflict" => (
            "api_route_no_key_conflict",
            "api-route set cannot combine --no-key with --key-env or --key-target",
            None,
        ),
        field => {
            let message = match field {
                "provider" | "model" => "provider and model must be valid ids",
                "key_env" => "key-env must be a valid environment variable name",
                "key_target" => "key-target must be a valid environment variable name",
                "base_url" => "base-url must be a valid HTTPS URL",
                "hosts" => "host must be a plain lower-case domain",
                "context_window" => "context-window must be a positive integer",
                "allowed_models" => "allowed model must be a valid id",
                _ => "runtime id must be a valid id",
            };
            ("api_route_invalid", message, Some(field))
        }
    };
    let mut details = [("reason".into(), JsonValue::String(reason.into()))]
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    if let Some(field) = field {
        details.insert("field".into(), JsonValue::String(field.into()));
    }
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details,
    }
}
fn price() -> ModelPrice {
    ModelPrice {
        input_per_mtok: 1.0,
        cached_input_per_mtok: Some(1.0),
        output_per_mtok: 1.0,
        currency: "USD".into(),
        source: "https://prices.example.test/a".into(),
        fetched_at: "2026-01-01".into(),
        verified: PriceVerified::Yes,
    }
}
fn amount(field: &str, value: f64) -> ModelPrice {
    let mut p = price();
    match field {
        "input" => p.input_per_mtok = value,
        "output" => p.output_per_mtok = value,
        _ => p.cached_input_per_mtok = Some(value),
    }
    p
}
fn text(field: &str, value: &str) -> ModelPrice {
    let mut p = price();
    match field {
        "currency" => p.currency = value.into(),
        "date" => p.fetched_at = value.into(),
        "source" => p.source = value.into(),
        "cached_none" => p.cached_input_per_mtok = None,
        _ => {
            p.source = value.into();
            p.verified = PriceVerified::FreeRoute;
        }
    }
    p
}
fn good(p: &ModelPrice, cap: f64) -> bool {
    valid_price(p, cap) && validate_price(p, cap) == Ok(())
}
fn bad(p: &ModelPrice, cap: f64) -> bool {
    !valid_price(p, cap) && validate_price(p, cap) == Err(error("price"))
}
fn input(fields: &[(&str, &str)]) -> ApiRouteInput {
    let mut i = ApiRouteInput {
        runtime_id: None,
        provider_id: "provider-a".into(),
        model_id: "model-a".into(),
        allowed_models: vec![],
        allow_discovered: false,
        base_url: None,
        context_window: None,
        key_env: None,
        key_target: None,
        no_key: false,
        hosts: vec![],
        actor: "human:a".into(),
    };
    for &(field, value) in fields {
        match field {
            "provider" => i.provider_id = value.into(),
            "model" => i.model_id = value.into(),
            "actor" => i.actor = value.into(),
            "runtime_id" => i.runtime_id = Some(value.into()),
            "allowed_models" => i.allowed_models = value.split('|').map(str::to_string).collect(),
            "allow_discovered" => i.allow_discovered = value == "yes",
            "base_url" => i.base_url = Some(value.into()),
            "context_window" => i.context_window = value.parse().ok(),
            "key_env" => i.key_env = Some(value.into()),
            "key_target" => i.key_target = Some(value.into()),
            "no_key" => i.no_key = value == "yes",
            _ => i.hosts = value.split('|').map(str::to_string).collect(),
        }
    }
    i
}
fn expected(fields: &[(&str, &str)]) -> ApiRoute {
    let i = input(fields);
    ApiRoute {
        runtime_id: i.runtime_id,
        provider_id: i.provider_id,
        model_id: i.model_id,
        allowed_models: match i.allowed_models.as_slice() {
            [] => vec!["model-a".into()],
            _ => i.allowed_models,
        },
        allow_discovered: i.allow_discovered,
        base_url: i.base_url,
        context_window: i.context_window,
        key_env: match i.key_env.as_deref() {
            Some("none") => None,
            Some(_) => i.key_env,
            None => Some("PROVIDER_A_API_KEY".into()),
        },
        key_target: i.key_target,
        no_key: i.no_key,
        hosts: i.hosts,
    }
}
fn accept(fields: &[(&str, &str)], result: &[(&str, &str)]) -> bool {
    validate_api_route_input(&input(fields)) == Ok(expected(result))
}
fn unchanged(fields: &[(&str, &str)]) -> bool {
    accept(fields, fields)
}
fn refuse(fields: &[(&str, &str)], kind: &str) -> bool {
    validate_api_route_input(&input(fields)) == Err(error(kind))
}
fn entry(model: &str, cost: bool) -> CatalogEntry {
    CatalogEntry {
        cli: "provider-a".into(),
        model: model.into(),
        efforts: vec![],
        cli_id: Some("rt-a".into()),
        price: cost.then(price),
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
    }
}
fn rows(kind: &str) -> Vec<CatalogEntry> {
    match kind {
        "empty" => vec![],
        "none" => vec![entry("model-a", false)],
        "duplicate" => vec![entry("model-a", true), entry("model-a", false)],
        "unicode" => vec![entry("模型", true)],
        "whitespace" => vec![entry(" ", true)],
        "path" => vec![entry("provider-a/model-a", true)],
        "many" => vec![entry("model-a", true); 128],
        _ => vec![entry("model-a", true)],
    }
}
#[test]
fn price_key_order() {
    assert!(
        price_keys()
            == vec![
                "input_per_mtok",
                "cached_input_per_mtok",
                "output_per_mtok",
                "currency",
                "source",
                "fetched_at",
                "verified",
            ],
        "case"
    );
}
#[test]
fn price_valid() {
    assert!(good(&price(), 10.0), "case");
}
#[test]
fn price_input_zero() {
    assert!(good(&amount("input", 0.0), 10.0), "case");
}
#[test]
fn price_input_below() {
    assert!(good(&amount("input", 9.9), 10.0), "case");
}
#[test]
fn price_input_cap() {
    assert!(bad(&amount("input", 10.0), 10.0), "case");
}
#[test]
fn price_input_above() {
    assert!(bad(&amount("input", 10.1), 10.0), "case");
}
#[test]
fn price_input_negative() {
    assert!(bad(&amount("input", -1.0), 10.0), "case");
}
#[test]
fn price_input_nan() {
    assert!(bad(&amount("input", f64::NAN), 10.0), "case");
}
#[test]
fn price_input_infinite() {
    assert!(bad(&amount("input", f64::INFINITY), 10.0), "case");
}
#[test]
fn price_output_zero() {
    assert!(good(&amount("output", 0.0), 10.0), "case");
}
#[test]
fn price_output_below() {
    assert!(good(&amount("output", 9.9), 10.0), "case");
}
#[test]
fn price_output_cap() {
    assert!(bad(&amount("output", 10.0), 10.0), "case");
}
#[test]
fn price_cached_zero() {
    assert!(good(&amount("cached", 0.0), 10.0), "case");
}
#[test]
fn price_cached_below() {
    assert!(good(&amount("cached", 9.9), 10.0), "case");
}
#[test]
fn price_cached_cap() {
    assert!(bad(&amount("cached", 10.0), 10.0), "case");
}
#[test]
fn price_cached_none() {
    assert!(good(&text("cached_none", ""), 10.0), "case");
}
#[test]
fn price_currency_empty() {
    assert!(bad(&text("currency", ""), 10.0), "case");
}
#[test]
fn price_currency_space() {
    assert!(bad(&text("currency", " "), 10.0), "case");
}
#[test]
fn price_currency_lower() {
    assert!(bad(&text("currency", "usd"), 10.0), "case");
}
#[test]
fn price_currency_short() {
    assert!(bad(&text("currency", "US"), 10.0), "case");
}
#[test]
fn price_currency_long() {
    assert!(bad(&text("currency", "USDD"), 10.0), "case");
}
#[test]
fn price_currency_unicode() {
    assert!(bad(&text("currency", "ÜSD"), 10.0), "case");
}
#[test]
fn price_currency_unknown() {
    assert!(good(&text("currency", "ZZZ"), 10.0), "case");
}
#[test]
fn price_date_bad_cases() {
    for (name, date) in [
        ("price_date_empty", ""),
        ("price_date_space", " 2026-01-01 "),
        ("price_date_month", "2026-13-01"),
        ("price_date_february", "2026-02-30"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(bad(&text("date", date), 10.0), "case {name}");
    }
}

#[test]
fn price_date_good_cases() {
    for (name, date) in [
        ("price_date_date", "2026-01-01"),
        ("price_date_z", "2026-01-01T01:02:03Z"),
        ("price_date_fraction", "2026-01-01T01:02:03.123Z"),
        ("price_date_plus", "2026-01-01T01:02:03+01:00"),
        ("price_date_minus", "2026-01-01T01:02:03-01:00"),
        ("price_date_fraction_plus", "2026-01-01T01:02:03.123+01:00"),
        ("price_date_fraction_minus", "2026-01-01T01:02:03.123-01:00"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(good(&text("date", date), 10.0), "case {name}");
    }
}
#[test]
fn price_source_http() {
    assert!(
        bad(&text("source", "http://prices.example.test/a"), 10.0),
        "case"
    );
}
#[test]
fn price_source_user() {
    assert!(
        bad(&text("source", "https://user@prices.example.test/a"), 10.0),
        "case"
    );
}
#[test]
fn price_source_no_host() {
    assert!(bad(&text("source", "https:///a"), 10.0), "case");
}
#[test]
fn price_free_text() {
    assert!(good(&text("free", "free"), 10.0), "case");
}
#[test]
fn price_free_blank() {
    assert!(bad(&text("free", "  "), 10.0), "case");
}
#[test]
fn price_huge() {
    assert!(bad(&text("currency", &"A".repeat(4096)), 10.0), "case");
}
#[test]
fn cap_valid() {
    assert!(good(&price(), 10.0), "case");
}
#[test]
fn cap_below() {
    assert!(bad(&price(), 0.9), "case");
}
#[test]
fn cap_equal() {
    assert!(bad(&price(), 1.0), "case");
}
#[test]
fn cap_above() {
    assert!(good(&price(), 1.1), "case");
}
#[test]
fn cap_negative() {
    assert!(bad(&price(), -1.0), "case");
}
#[test]
fn cap_infinite() {
    assert!(bad(&price(), f64::INFINITY), "case");
}
#[test]
fn cap_max() {
    assert!(good(&price(), f64::MAX), "case");
}
#[test]
fn validate_price_valid() {
    assert!(good(&price(), 10.0), "case");
}
#[test]
fn validate_price_empty() {
    assert!(bad(&text("currency", ""), 10.0), "case");
}
#[test]
fn validate_price_space() {
    assert!(bad(&text("currency", " "), 10.0), "case");
}
#[test]
fn validate_price_invalid() {
    assert!(bad(&amount("input", 10.0), 10.0), "case");
}
#[test]
fn validate_price_cached_none() {
    assert!(good(&text("cached_none", ""), 10.0), "case");
}
#[test]
fn validate_price_unknown() {
    assert!(good(&text("currency", "ZZZ"), 10.0), "case");
}
#[test]
fn validate_price_negative() {
    assert!(bad(&amount("input", -1.0), 10.0), "case");
}
#[test]
fn validate_price_unicode() {
    assert!(bad(&text("currency", "ÜSD"), 10.0), "case");
}
#[test]
fn validate_price_huge() {
    assert!(bad(&text("currency", &"A".repeat(4096)), 10.0), "case");
}
#[test]
fn validate_cap_valid() {
    assert!(good(&price(), 10.0), "case");
}
#[test]
fn validate_cap_below() {
    assert!(bad(&price(), 0.9), "case");
}
#[test]
fn validate_cap_equal() {
    assert!(bad(&price(), 1.0), "case");
}
#[test]
fn validate_cap_above() {
    assert!(good(&price(), 1.1), "case");
}
#[test]
fn validate_cap_negative() {
    assert!(bad(&price(), -1.0), "case");
}
#[test]
fn validate_cap_nan() {
    assert!(bad(&price(), f64::NAN), "case");
}
#[test]
fn validate_cap_max() {
    assert!(good(&price(), f64::MAX), "case");
}
#[test]
fn model_price_found_cases() {
    for (name, kind, model) in [
        ("model_price_exact", "one", "model-a"),
        ("model_price_alias", "one", "rt-a"),
        ("model_price_first", "duplicate", "model-a"),
        ("model_price_whitespace_row", "whitespace", " "),
        ("model_price_unicode_row", "unicode", "模型"),
        ("model_price_many", "many", "model-a"),
        ("model_price_unknown_row", "path", "provider-a/model-a"),
        ("model_price_unicode_name", "unicode", "模型"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            price_for_model(&rows(kind), model) == Some(price()),
            "case {name}"
        );
    }
}
#[test]
fn model_price_missing_cases() {
    for (name, kind, model) in [
        ("model_price_no_price", "none", "model-a"),
        ("model_price_empty_rows", "empty", "model-a"),
        ("model_price_empty_name", "one", ""),
        ("model_price_space_name", "one", " model-a "),
        ("model_price_missing", "one", "missing"),
        ("model_price_slash", "one", "provider-a/model-a"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(price_for_model(&rows(kind), model).is_none(), "case {name}");
    }
}
#[test]
fn model_price_huge() {
    assert!(
        price_for_model(&rows("one"), &"a".repeat(4096)).is_none(),
        "case"
    );
}
#[test]
fn route_valid() {
    assert!(
        validate_api_route_input(&input(&[])) == Ok(expected(&[])),
        "case"
    );
}
#[test]
fn route_punctuation() {
    assert!(
        accept(
            &[("provider", "provider-a.test")],
            &[
                ("provider", "provider-a.test"),
                ("key_env", "PROVIDER_A_TEST_API_KEY"),
            ],
        ),
        "case"
    );
}
#[test]
fn route_key_env() {
    assert!(
        accept(&[("key_env", "SOURCE_KEY")], &[("key_env", "SOURCE_KEY")]),
        "case"
    );
}
#[test]
fn route_keys() {
    assert!(
        unchanged(&[("key_env", "SOURCE_KEY"), ("key_target", "TARGET_KEY")]),
        "case"
    );
}
#[test]
fn route_shared_key() {
    assert!(
        accept(
            &[("key_env", "WEFTON_API_KEY")],
            &[("key_env", "WEFTON_API_KEY")]
        ),
        "case"
    );
}
#[test]
fn route_no_key() {
    assert!(
        accept(
            &[("no_key", "yes")],
            &[("no_key", "yes"), ("key_env", "none")]
        ),
        "case"
    );
}
#[test]
fn route_prefix() {
    assert!(
        accept(
            &[
                ("model", "provider-a/model-a"),
                ("allowed_models", "provider-a/rt-a"),
            ],
            &[("allowed_models", "model-a|rt-a")],
        ),
        "case"
    );
}
#[test]
fn route_allowed_order() {
    assert!(
        accept(
            &[("allowed_models", "rt-a|model-a|rt-a|model-b")],
            &[("allowed_models", "model-a|rt-a|model-b")],
        ),
        "case"
    );
}
#[test]
fn route_host_order() {
    assert!(
        accept(
            &[
                ("hosts", "b.example.test|example.test|b.example.test"),
                ("base_url", "https://example.test/a"),
            ],
            &[
                ("hosts", "b.example.test|example.test"),
                ("base_url", "https://example.test/a"),
            ],
        ),
        "case"
    );
}
#[test]
fn route_base_host() {
    assert!(
        accept(
            &[("base_url", "HTTPS://EXAMPLE.test/a")],
            &[
                ("base_url", "HTTPS://EXAMPLE.test/a"),
                ("hosts", "example.test")
            ],
        ),
        "case"
    );
}
#[test]
fn route_runtime() {
    assert!(
        unchanged(&[("runtime_id", "rt-a"), ("allow_discovered", "yes")]),
        "case"
    );
}
fn pairs<'a, const N: usize>(fields: &'a [(&'a str, &'a str); N]) -> &'a [(&'a str, &'a str)] {
    fields
}

#[test]
fn route_refusal_cases() {
    for (name, fields, kind) in [
        ("route_actor", pairs(&[("actor", "agent:a")]), "actor"),
        ("route_actor_empty", pairs(&[("actor", "")]), "actor"),
        (
            "route_actor_space",
            pairs(&[("actor", "human: a")]),
            "actor",
        ),
        (
            "route_provider_empty",
            pairs(&[("provider", "")]),
            "required",
        ),
        ("route_model_empty", pairs(&[("model", "")]), "required"),
        (
            "route_conflict",
            pairs(&[("no_key", "yes"), ("key_env", "SOURCE_KEY")]),
            "conflict",
        ),
        (
            "route_conflict_target",
            pairs(&[("no_key", "yes"), ("key_target", "TARGET_KEY")]),
            "conflict",
        ),
        (
            "route_provider_bad",
            pairs(&[("provider", "../bad")]),
            "provider",
        ),
        ("route_model_bad", pairs(&[("model", "?")]), "model"),
        ("route_key_env_bad", pairs(&[("key_env", "bad")]), "key_env"),
        (
            "route_key_target_bad",
            pairs(&[("key_target", "bad")]),
            "key_target",
        ),
        (
            "route_url_bad",
            pairs(&[("base_url", "http://example.test")]),
            "base_url",
        ),
        (
            "route_host_bad",
            pairs(&[("hosts", "*.example.test")]),
            "hosts",
        ),
        (
            "route_host_upper",
            pairs(&[("hosts", "Example.test")]),
            "hosts",
        ),
        ("route_host_ip", pairs(&[("hosts", "1.2.3.4")]), "hosts"),
        (
            "route_host_unicode",
            pairs(&[("hosts", "é.example.test")]),
            "hosts",
        ),
        (
            "route_allowed_bad",
            pairs(&[("allowed_models", "?")]),
            "allowed_models",
        ),
        (
            "route_runtime_bad",
            pairs(&[("runtime_id", "?")]),
            "runtime_id",
        ),
        (
            "route_prefix_empty",
            pairs(&[("model", "provider-a/")]),
            "allowed_models",
        ),
        (
            "route_context_zero",
            pairs(&[("context_window", "0")]),
            "context_window",
        ),
        (
            "route_context_over",
            pairs(&[("context_window", "9007199254740992")]),
            "context_window",
        ),
        (
            "route_context_max",
            pairs(&[("context_window", "18446744073709551615")]),
            "context_window",
        ),
        (
            "precedence_actor_before_required",
            pairs(&[("actor", "agent:a"), ("provider", "")]),
            "actor",
        ),
        (
            "precedence_required_before_conflict",
            pairs(&[
                ("provider", ""),
                ("no_key", "yes"),
                ("key_env", "SOURCE_KEY"),
            ]),
            "required",
        ),
        (
            "precedence_conflict_before_provider",
            pairs(&[
                ("no_key", "yes"),
                ("key_env", "SOURCE_KEY"),
                ("provider", "../bad"),
            ]),
            "conflict",
        ),
        (
            "precedence_provider_before_model",
            pairs(&[("provider", "../bad"), ("model", "?")]),
            "provider",
        ),
        (
            "precedence_model_before_key",
            pairs(&[("model", "?"), ("key_env", "bad")]),
            "model",
        ),
        (
            "precedence_key_before_target",
            pairs(&[("key_env", "bad"), ("key_target", "bad")]),
            "key_env",
        ),
        (
            "precedence_target_before_url",
            pairs(&[("key_target", "bad"), ("base_url", "http://example.test")]),
            "key_target",
        ),
        (
            "precedence_url_before_host",
            pairs(&[
                ("base_url", "http://example.test"),
                ("hosts", "*.example.test"),
            ]),
            "base_url",
        ),
        (
            "precedence_host_before_context",
            pairs(&[("hosts", "*.example.test"), ("context_window", "0")]),
            "hosts",
        ),
        (
            "precedence_context_before_allowed",
            pairs(&[("context_window", "0"), ("allowed_models", "?")]),
            "context_window",
        ),
        (
            "precedence_allowed_before_runtime",
            pairs(&[("allowed_models", "?"), ("runtime_id", "?")]),
            "allowed_models",
        ),
        (
            "route_ipv6",
            pairs(&[("base_url", "https://[::1]/a")]),
            "hosts",
        ),
        (
            "route_no_key_empty_target",
            pairs(&[("no_key", "yes"), ("key_target", "")]),
            "key_target",
        ),
        (
            "route_no_key_both_empty",
            pairs(&[("no_key", "yes"), ("key_env", ""), ("key_target", "")]),
            "key_target",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(refuse(fields, kind), "case {name}");
    }
}
#[test]
fn route_context_safe() {
    assert!(unchanged(&[("context_window", "9007199254740991")]), "case");
}
#[test]
fn route_huge() {
    assert!(refuse(&[("model", &"a".repeat(4096))], "model"), "case");
}
#[test]
fn clear_valid() {
    assert!(validate_api_route_clear(None, "human:a") == Ok(()), "case");
}
#[test]
fn clear_agent() {
    assert!(
        validate_api_route_clear(None, "agent:a") == Err(error("actor")),
        "case"
    );
}
#[test]
fn clear_empty() {
    assert!(
        validate_api_route_clear(None, "") == Err(error("actor")),
        "case"
    );
}
#[test]
fn clear_space() {
    assert!(
        validate_api_route_clear(None, "human: a") == Err(error("actor")),
        "case"
    );
}
#[test]
fn clear_unicode_actor() {
    assert!(validate_api_route_clear(None, "human:人") == Ok(()), "case");
}
#[test]
fn clear_unknown_actor() {
    assert!(
        validate_api_route_clear(None, "human:rt-a") == Ok(()),
        "case"
    );
}
#[test]
fn clear_huge_actor() {
    assert!(
        validate_api_route_clear(None, &format!("human:{}", "a".repeat(4096))) == Ok(()),
        "case"
    );
}
#[test]
fn clear_runtime_valid() {
    assert!(
        validate_api_route_clear(Some("rt-a"), "human:a") == Ok(()),
        "case"
    );
}
#[test]
fn clear_refused_cases() {
    for (name, runtime, actor, kind) in [
        ("clear_runtime_empty", "", "human:a", "runtime_id"),
        ("clear_runtime_space", " ", "human:a", "runtime_id"),
        ("clear_runtime_bad", "?", "human:a", "runtime_id"),
        ("clear_runtime_unicode", "人", "human:a", "runtime_id"),
        ("clear_actor_before_runtime", "?", "agent:a", "actor"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            validate_api_route_clear(Some(runtime), actor) == Err(error(kind)),
            "case {name}"
        );
    }
}
#[test]
fn clear_runtime_unknown() {
    assert!(
        validate_api_route_clear(Some("rt-b"), "human:a") == Ok(()),
        "case"
    );
}
#[test]
fn clear_default() {
    assert!(validate_api_route_clear(None, "human:a") == Ok(()), "case");
}
#[test]
fn clear_runtime_len_100() {
    assert!(
        validate_api_route_clear(Some(&"a".repeat(100)), "human:a") == Ok(()),
        "case"
    );
}
#[test]
fn clear_runtime_len_101() {
    assert!(
        validate_api_route_clear(Some(&"a".repeat(101)), "human:a") == Ok(()),
        "case"
    );
}
#[test]
fn clear_runtime_len_102() {
    assert!(
        validate_api_route_clear(Some(&"a".repeat(102)), "human:a") == Err(error("runtime_id")),
        "case"
    );
}
#[test]
fn clear_runtime_huge() {
    assert!(
        validate_api_route_clear(Some(&"a".repeat(4096)), "human:a") == Err(error("runtime_id")),
        "case"
    );
}
#[test]
fn configured_some() {
    assert!(api_route_configured(Some(&expected(&[]))), "case");
}
#[test]
fn configured_present_cases() {
    for (name, key, value) in [
        ("configured_empty", "model", ""),
        ("configured_space", "model", " "),
        ("configured_unknown", "model", "rt-a"),
        ("configured_unicode", "model", "人"),
        ("configured_duplicate", "hosts", "example.test|example.test"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            api_route_configured(Some(&expected(&[(key, value)]))),
            "case {name}"
        );
    }
}
#[test]
fn configured_none() {
    assert!(!api_route_configured(None), "case");
}
#[test]
fn configured_huge() {
    assert!(
        api_route_configured(Some(&expected(&[("model", &"a".repeat(4096))]))),
        "case"
    );
}
#[test]
fn route_context_below() {
    assert!(unchanged(&[("context_window", "9007199254740990")]), "case");
}
#[test]
fn validate_price_below() {
    assert!(good(&amount("input", 9.9), 10.0), "case");
}
#[test]
fn validate_price_above() {
    assert!(bad(&amount("input", 10.1), 10.0), "case");
}
#[test]
fn model_price_empty_row() {
    assert!(
        price_for_model(&[entry("", true)], "model-a").is_none(),
        "case"
    );
}
#[test]
fn validate_price_currency() {
    assert!(bad(&text("currency", "usd"), 10.0), "case");
}

#[test]
fn route_no_key_empty_env() {
    assert!(
        accept(
            &[("no_key", "yes"), ("key_env", "")],
            &[("no_key", "yes"), ("key_env", "none")]
        ),
        "case"
    );
}
#[test]
fn model_price_empty_name_matching_row() {
    assert!(price_for_model(&[entry("", true)], "").is_none(), "case");
}
#[test]
fn model_price_exact_before_earlier_alias() {
    let mut alias = entry("model-b", true);
    alias.cli_id = Some("model-a".into());
    let mut exact = entry("model-a", true);
    let mut exact_price = price();
    exact_price.input_per_mtok = 2.0;
    exact.price = Some(exact_price.clone());
    assert!(
        price_for_model(&[alias, exact], "model-a") == Some(exact_price),
        "case"
    );
}
#[test]
fn route_key_len_63() {
    assert!(unchanged(&[("key_env", &"A".repeat(63))]), "case");
}
#[test]
fn route_key_len_64() {
    assert!(unchanged(&[("key_env", &"A".repeat(64))]), "case");
}
#[test]
fn route_key_len_65() {
    assert!(refuse(&[("key_env", &"A".repeat(65))], "key_env"), "case");
}
#[test]
fn route_host_len_252() {
    let host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(60),
    );
    assert!(host.len() == 252 && unchanged(&[("hosts", &host)]), "case");
}
#[test]
fn route_host_len_253() {
    let host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(61),
    );
    assert!(host.len() == 253 && unchanged(&[("hosts", &host)]), "case");
}
#[test]
fn route_host_len_254() {
    let host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(63),
        "a".repeat(62),
    );
    assert!(
        host.len() == 254 && refuse(&[("hosts", &host)], "hosts"),
        "case"
    );
}
#[test]
fn route_host_label_62() {
    assert!(unchanged(&[("hosts", &"a".repeat(62))]), "case");
}
#[test]
fn route_host_label_63() {
    assert!(unchanged(&[("hosts", &"a".repeat(63))]), "case");
}
#[test]
fn route_host_label_64() {
    assert!(refuse(&[("hosts", &"a".repeat(64))], "hosts"), "case");
}
