use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::model_choice::decimal;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_model_rules::gateway_config::{
    GatewayConfig, GatewayProviderConfig, parse_gateway_config, validate_gateway_config,
};
use wefton_model_rules::gateway_oxllm::{
    ProviderRow, ServerKnobs, pi_compat_flags, provider_table, provider_table_from_json,
    render_oxllm_config,
};
use wefton_model_rules::gateway_policy::{
    GatewayRefusal, GatewaySelection, ProviderSpending, choose_gateway_provider,
    gateway_route_permitted,
};

const PERIOD_START: Duration = Duration::from_secs(1_793_491_200);
const PERIOD_RESET: Duration = Duration::from_secs(1_796_083_200);

fn period_start() -> std::time::SystemTime {
    UNIX_EPOCH + PERIOD_START
}

fn period_reset() -> std::time::SystemTime {
    UNIX_EPOCH + PERIOD_RESET
}

fn gc() -> GatewayConfig {
    GatewayConfig {
        enabled: true,
        providers: vec![
            GatewayProviderConfig {
                provider_id: "p-a".to_string(),
                model_id: "m-a".to_string(),
                per_provider_cap: Some(decimal("10").expect("decimal fixture")),
            },
            GatewayProviderConfig {
                provider_id: "p-b".to_string(),
                model_id: "m-b".to_string(),
                per_provider_cap: Some(decimal("10").expect("decimal fixture")),
            },
        ],
        monthly_cap: Some(decimal("100").expect("decimal fixture")),
    }
}

fn spending(provider_id: &str, spent_usd: &str) -> ProviderSpending {
    ProviderSpending {
        provider_id: provider_id.to_string(),
        spent_usd: decimal(spent_usd).expect("decimal fixture"),
        period_start: period_start(),
        period_reset: period_reset(),
    }
}

fn select(
    config: &GatewayConfig,
    slice: &[ProviderSpending],
    monthly_spent: &str,
) -> GatewaySelection {
    choose_gateway_provider(
        config,
        slice,
        &decimal(monthly_spent).expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider")
}

fn provider(provider_id: &str, cap: Option<&str>) -> GatewayProviderConfig {
    GatewayProviderConfig {
        provider_id: provider_id.to_string(),
        model_id: "m-x".to_string(),
        per_provider_cap: cap.map(|text| decimal(text).expect("decimal fixture")),
    }
}

#[test]
fn g1_route_permitted_enabled_api_billed() {
    assert!(gateway_route_permitted(&gc(), true));
}

#[test]
fn g1_route_not_permitted_when_disabled() {
    let mut config = gc();
    config.enabled = false;
    assert!(!gateway_route_permitted(&config, true));
}

#[test]
fn g1_route_never_for_subscription_billed() {
    assert!(!gateway_route_permitted(&gc(), false));
}

#[test]
fn g1_choose_disabled_refusal() {
    let mut config = gc();
    config.enabled = false;
    let result =
        choose_gateway_provider(&config, &[], &decimal("0").expect("decimal fixture"), true)
            .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::Disabled));
}

#[test]
fn g1_choose_subscription_billed_refusal() {
    let result =
        choose_gateway_provider(&gc(), &[], &decimal("0").expect("decimal fixture"), false)
            .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::SubscriptionBilled));
}

#[test]
fn g1_choose_order_cases() {
    for (name, first, second, budget, expected) in [
        (
            "g1_choose_first_provider_in_order",
            ("p-a", "5"),
            ("p-b", "0"),
            "5",
            "p-a",
        ),
        (
            "g1_choose_falls_back_when_first_at_cap",
            ("p-a", "10"),
            ("p-b", "0"),
            "10",
            "p-b",
        ),
        (
            "g1_choose_config_order_beats_spending_order",
            ("p-b", "0"),
            ("p-a", "0"),
            "0",
            "p-a",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let config = gc();
        let slice = vec![spending(first.0, first.1), spending(second.0, second.1)];
        let result = choose_gateway_provider(
            &config,
            &slice,
            &decimal(budget).expect("decimal fixture"),
            true,
        )
        .expect("choose_gateway_provider");
        assert_eq!(
            result.provider_id,
            Some(expected.to_string()),
            "case {name}"
        );
        assert_eq!(result.refusal, None, "case {name}");
    }
}

#[test]
fn g1_choose_missing_zero_cap_provider_is_exhausted() {
    let mut config = gc();
    config.providers[1].per_provider_cap = Some(decimal("0").expect("decimal fixture"));
    let slice = vec![spending("p-a", "10")];
    let result = select(&config, &slice, "10");
    assert_eq!(result.refusal, Some(GatewayRefusal::ProvidersExhausted));
    assert_eq!(result.provider_id, None);
}

#[test]
fn g1_choose_provider_just_under_cap_served() {
    let config = gc();
    let slice = vec![spending("p-a", "9.999999999")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("0").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_uncapped_provider_never_capped() {
    let mut config = gc();
    config.providers = vec![GatewayProviderConfig {
        provider_id: "p-a".to_string(),
        model_id: "m-a".to_string(),
        per_provider_cap: None,
    }];
    config.monthly_cap = None;
    let slice = vec![spending("p-a", "1000000")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("1000000").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_all_providers_capped_exhausted() {
    let config = gc();
    let slice = vec![spending("p-a", "10"), spending("p-b", "10")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("20").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::ProvidersExhausted));
}

#[test]
fn g1_choose_all_providers_capped_headroom_control() {
    let config = gc();
    let slice = vec![spending("p-a", "0"), spending("p-b", "10")];
    let result = select(&config, &slice, "20");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
}

#[test]
fn g1_choose_monthly_cap_reached_refusal() {
    let config = gc();
    let slice = vec![spending("p-a", "0")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("100").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::MonthlyCapReached));
}

#[test]
fn g1_choose_monthly_cap_exceeded_headroom_control() {
    let mut config = gc();
    config.monthly_cap = None;
    let slice = vec![spending("p-a", "0")];
    let result = select(&config, &slice, "150");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
}

#[test]
fn g1_choose_monthly_cap_just_under_allows() {
    let config = gc();
    let slice = vec![spending("p-a", "0")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("99.999999999").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_no_monthly_cap_is_unlimited() {
    let mut config = gc();
    config.monthly_cap = None;
    let slice = vec![spending("p-a", "0")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("1000000000").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_monthly_cap_checked_before_provider_caps() {
    let config = gc();
    let slice = vec![spending("p-a", "10"), spending("p-b", "10")];
    let result = choose_gateway_provider(
        &config,
        &slice,
        &decimal("100").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::MonthlyCapReached));
}

#[test]
fn g1_choose_monthly_spend_cap_boundary() {
    let slice = vec![];
    let mut config = gc();
    config.monthly_cap = Some(decimal("99.999999999").expect("decimal fixture"));
    let below = select(&config, &slice, "100");
    assert_eq!(below.refusal, Some(GatewayRefusal::MonthlyCapReached));
    assert_eq!(below.provider_id, None);

    config.monthly_cap = Some(decimal("100").expect("decimal fixture"));
    let equal = select(&config, &slice, "100");
    assert_eq!(equal.refusal, Some(GatewayRefusal::MonthlyCapReached));
    assert_eq!(equal.provider_id, None);

    config.monthly_cap = Some(decimal("100.000000001").expect("decimal fixture"));
    let above = select(&config, &slice, "100");
    assert_eq!(above.provider_id, Some("p-a".to_string()));
    assert_eq!(above.refusal, None);
}

#[test]
fn e1_9_cap_comparison_is_numeric() {
    let config = gc();
    let under = vec![spending("p-a", "9.5")];
    let under_result = choose_gateway_provider(
        &config,
        &under,
        &decimal("0").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(under_result.provider_id, Some("p-a".to_string()));
    assert_eq!(under_result.refusal, None);

    let over = vec![spending("p-a", "100")];
    let over_result = choose_gateway_provider(
        &config,
        &over,
        &decimal("0").expect("decimal fixture"),
        true,
    )
    .expect("choose_gateway_provider");
    assert_eq!(over_result.provider_id, Some("p-b".to_string()));
    assert_eq!(over_result.refusal, None);
}

#[test]
fn g1_choose_monthly_cap_exceeded_refusal() {
    let config = gc();
    let slice = vec![spending("p-a", "0")];
    let result = select(&config, &slice, "150");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::MonthlyCapReached));
}

#[test]
fn g1_choose_no_providers_exhausted() {
    let mut config = gc();
    config.providers = vec![];
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::ProvidersExhausted));
}

#[test]
fn g1_choose_zero_monthly_cap_reached() {
    let mut config = gc();
    config.monthly_cap = Some(decimal("0").expect("decimal fixture"));
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::MonthlyCapReached));
}

#[test]
fn g1_choose_negative_monthly_cap_reached() {
    let mut config = gc();
    config.monthly_cap = Some(decimal("-1").expect("decimal fixture"));
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, None);
    assert_eq!(result.refusal, Some(GatewayRefusal::MonthlyCapReached));
}

#[test]
fn g1_choose_duplicate_providers_first_serves() {
    let mut config = gc();
    config.providers = vec![
        provider("p-a", None),
        provider("p-a", None),
        provider("p-b", None),
    ];
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_empty_provider_id_reachable() {
    let p = provider("", None);
    assert!(p.provider_id.is_empty());
    let mut config = gc();
    config.providers = vec![p];
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, Some(String::new()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_whitespace_provider_id_reachable() {
    let p = provider("   ", None);
    assert!(p.provider_id.chars().all(char::is_whitespace));
    let mut config = gc();
    config.providers = vec![p];
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, Some("   ".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_nonascii_config_provider_id() {
    let mut config = gc();
    config.providers = vec![provider("p-α", None)];
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, Some("p-α".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_spending_empty_provider_id_reachable() {
    let row = spending("", "100");
    assert!(row.provider_id.is_empty());
    let config = gc();
    let result = select(&config, &[row], "0");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_spending_whitespace_provider_id_reachable() {
    let row = spending("   ", "100");
    assert!(row.provider_id.chars().all(char::is_whitespace));
    let config = gc();
    let result = select(&config, &[row], "0");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_spending_cases() {
    for (name, spending_id, spent, budget, expected) in [
        (
            "g1_choose_spending_nonascii_provider_id",
            "p-α",
            "1000",
            "0",
            "p-a",
        ),
        (
            "g1_choose_missing_row_is_zero_spent",
            "p-a",
            "10",
            "10",
            "p-b",
        ),
        (
            "g1_choose_unknown_spending_id_ignored",
            "p-z",
            "1000",
            "0",
            "p-a",
        ),
        ("g1_choose_negative_spent_served", "p-a", "-1", "0", "p-a"),
        (
            "g1_choose_negative_monthly_spent_allows",
            "p-a",
            "0",
            "-1",
            "p-a",
        ),
        ("g1_choose_zero_spent_serves", "p-a", "0", "0", "p-a"),
    ] {
        let _case_name = crate::CaseName(name);
        let config = gc();
        let slice = vec![spending(spending_id, spent)];
        let result = select(&config, &slice, budget);
        assert_eq!(
            result.provider_id,
            Some(expected.to_string()),
            "case {name}"
        );
        assert_eq!(result.refusal, None, "case {name}");
    }
}

#[test]
fn g1_choose_empty_spending_serves_first() {
    let config = gc();
    let result = select(&config, &[], "0");
    assert_eq!(result.provider_id, Some("p-a".to_string()));
    assert_eq!(result.refusal, None);
}

#[test]
fn g1_choose_duplicate_spending_first_row_wins() {
    let config = gc();
    let slice = vec![spending("p-a", "10"), spending("p-a", "0")];
    let result = select(&config, &slice, "10");
    assert_eq!(result.provider_id, Some("p-b".to_string()));
    assert_eq!(result.refusal, None);
}

fn jstr(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn jobj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn jarr(items: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(items)
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("no reason in {error:?} (details: {other:?})"),
    }
}

fn rt16b_entry(id: &str, model: &str, cap: Option<&str>) -> JsonValue {
    let mut row = vec![
        ("provider_id".to_string(), jstr(id)),
        ("model_id".to_string(), jstr(model)),
    ];
    if let Some(cap) = cap {
        row.push(("per_provider_cap".to_string(), jstr(cap)));
    }
    JsonValue::Object(row.into_iter().collect())
}

fn rt16b_valid_json() -> JsonValue {
    jobj(vec![
        ("enabled", JsonValue::Bool(true)),
        (
            "providers",
            jarr(vec![
                rt16b_entry("groq", "openai/gpt-oss-20b", Some("10")),
                rt16b_entry("nim", "nvidia/nemotron-3.5-lightning-30b-a3b", None),
                rt16b_entry("gemini", "gemini-3.1-flash-lite", Some("0")),
            ]),
        ),
        ("monthly_cap", jstr("50")),
    ])
}

fn rt16b_valid_config() -> GatewayConfig {
    GatewayConfig {
        enabled: true,
        providers: vec![
            GatewayProviderConfig {
                provider_id: "groq".to_string(),
                model_id: "openai/gpt-oss-20b".to_string(),
                per_provider_cap: Some(decimal("10").expect("decimal fixture")),
            },
            GatewayProviderConfig {
                provider_id: "nim".to_string(),
                model_id: "nvidia/nemotron-3.5-lightning-30b-a3b".to_string(),
                per_provider_cap: None,
            },
            GatewayProviderConfig {
                provider_id: "gemini".to_string(),
                model_id: "gemini-3.1-flash-lite".to_string(),
                per_provider_cap: Some(decimal("0").expect("decimal fixture")),
            },
        ],
        monthly_cap: Some(decimal("50").expect("decimal fixture")),
    }
}

fn rt16b_knobs() -> ServerKnobs {
    ServerKnobs::with_port(9202)
}

fn rt16b_keys() -> Vec<String> {
    ["GROQ_API_KEY", "NIM_API_KEY", "GEMINI_API_KEY"]
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn rt16b_parse_valid_config() {
    let config = parse_gateway_config(&rt16b_valid_json()).expect("parse valid config");
    assert_eq!(config, rt16b_valid_config());
    assert_eq!(config.providers.len(), 3);
    assert_eq!(config.providers[0].provider_id, "groq");
    assert_eq!(config.providers[1].per_provider_cap, None);
    validate_gateway_config(&config).expect("validate valid config");
}

#[test]
fn rt16b_parse_refuses() {
    let mut bad = rt16b_valid_json();
    if let JsonValue::Object(ref mut root) = bad {
        root.insert("api_key".to_string(), jstr("x"));
    }
    let error = parse_gateway_config(&bad).expect_err("unknown field must fail");
    assert_eq!(reason_of(&error), "gateway_config_secret");
    assert!(error.message.contains("gateway_config_secret"));
    assert!(format!("{error:?}").contains("gateway_config_secret"));

    let unknown = jobj(vec![
        ("enabled", JsonValue::Bool(true)),
        ("providers", jarr(vec![rt16b_entry("no-such", "m", None)])),
    ]);
    let error = parse_gateway_config(&unknown).expect_err("unknown provider must fail");
    assert_eq!(reason_of(&error), "gateway_config_invalid");

    let mut negative = rt16b_valid_json();
    if let JsonValue::Object(ref mut root) = negative
        && let Some(JsonValue::Array(rows)) = root.get_mut("providers")
        && let Some(JsonValue::Object(first)) = rows.get_mut(0)
    {
        first.insert("per_provider_cap".to_string(), jstr("-1"));
    }
    let error = parse_gateway_config(&negative).expect_err("negative cap must fail");
    assert_eq!(reason_of(&error), "gateway_config_invalid");
    let mut negative_monthly = rt16b_valid_json();
    if let JsonValue::Object(ref mut root) = negative_monthly {
        root.insert("monthly_cap".to_string(), jstr("-0.5"));
    }
    let error = parse_gateway_config(&negative_monthly).expect_err("negative monthly cap");
    assert_eq!(reason_of(&error), "gateway_config_invalid");

    for (name, value) in [
        ("token", "abc"),
        ("model_id", "sk-live-abcdef"),
        ("model_id", "AIzaSyD-example"),
        ("model_id", "hunter2-password-x"),
        ("provider_id", "my-bearer-thing"),
    ] {
        let sneaky = jobj(vec![
            ("enabled", JsonValue::Bool(true)),
            (
                "providers",
                jarr(vec![jobj(vec![
                    ("provider_id", jstr("groq")),
                    ("model_id", jstr("openai/gpt-oss-20b")),
                    (name, jstr(value)),
                ])]),
            ),
        ]);
        let error = parse_gateway_config(&sneaky).expect_err("secret-looking field");
        assert_eq!(
            reason_of(&error),
            "gateway_config_secret",
            "for {name}={value}"
        );
    }

    let bad_decimal = jobj(vec![
        ("enabled", JsonValue::Bool(true)),
        (
            "providers",
            jarr(vec![rt16b_entry("groq", "openai/gpt-oss-20b", Some("ten"))]),
        ),
    ]);
    assert_eq!(
        reason_of(&parse_gateway_config(&bad_decimal).expect_err("bad decimal")),
        "gateway_config_invalid"
    );
    let bad_type = jobj(vec![("enabled", jstr("yes")), ("providers", jarr(vec![]))]);
    assert_eq!(
        reason_of(&parse_gateway_config(&bad_type).expect_err("bad type")),
        "gateway_config_invalid"
    );

    let mut config = rt16b_valid_config();
    config.providers[0].model_id = "sk-live-abcdef".to_string();
    assert_eq!(
        reason_of(&validate_gateway_config(&config).expect_err("secret struct value")),
        "gateway_config_secret"
    );
    let mut config = rt16b_valid_config();
    config.providers[0].provider_id = "no-such".to_string();
    assert_eq!(
        reason_of(&validate_gateway_config(&config).expect_err("unknown provider")),
        "gateway_config_invalid"
    );
    let mut config = rt16b_valid_config();
    config.monthly_cap = Some(decimal("-1").expect("decimal fixture"));
    assert_eq!(
        reason_of(&validate_gateway_config(&config).expect_err("negative struct cap")),
        "gateway_config_invalid"
    );
}

fn rt16b_row(id: &str, base_url: &str, key_env: &str) -> String {
    format!(
        "{{\"id\":\"{id}\",\"base_url\":\"{base_url}\",\"key_env\":\"{key_env}\",\
         \"default_model\":\"m\",\"api\":\"openai\",\"compat\":{{}}}}"
    )
}

fn rt16b_table(rows: &[String]) -> String {
    format!("[{}]", rows.join(","))
}

#[test]
fn rt16b_provider_table() {
    let table = provider_table().expect("production table");
    assert_eq!(table.len(), 5);
    assert_eq!(table[0].id, "openrouter");
    assert_eq!(table[0].base_url, "https://openrouter.ai/api/v1/");
    assert_eq!(table[0].key_env, "OPENROUTER_API_KEY");
    assert_eq!(table[0].default_model, "nvidia/nemotron-3.5-lightning:free");
    assert_eq!(table[0].api, "openai");
    assert_eq!(table[0].compat_supports_store, None);
    assert_eq!(table[1].id, "nim");
    assert_eq!(table[1].base_url, "https://integrate.api.nvidia.com/v1/");
    assert_eq!(table[1].key_env, "NIM_API_KEY");
    assert_eq!(
        table[1].default_model,
        "nvidia/nemotron-3.5-lightning-30b-a3b"
    );
    assert_eq!(table[2].id, "groq");
    assert_eq!(table[2].key_env, "GROQ_API_KEY");
    assert_eq!(table[2].default_model, "openai/gpt-oss-20b");
    assert_eq!(table[3].id, "gemini");
    assert_eq!(
        table[3].base_url,
        "https://generativelanguage.googleapis.com/v1beta/openai/"
    );
    assert_eq!(table[3].key_env, "GEMINI_API_KEY");
    assert_eq!(table[3].default_model, "gemini-3.1-flash-lite");
    assert_eq!(table[3].compat_supports_store, Some(false));
    assert_eq!(table[4].id, "anthropic");
    assert_eq!(table[4].base_url, "https://api.anthropic.com/v1/");
    assert_eq!(table[4].key_env, "ANTHROPIC_API_KEY");
    assert_eq!(table[4].default_model, "claude-haiku-4-5-20251001");
    assert_eq!(table[4].api, "anthropic");
    assert_eq!(table[4].compat_supports_store, None);
    assert_eq!(
        pi_compat_flags(&table, "groq")
            .expect("groq flags")
            .supports_store,
        None
    );

    let good = rt16b_row("a", "https://a.example.com/v1/", "A_API_KEY");

    let cases = [
        rt16b_table(&[rt16b_row("a", "http://a.example.com/v1/", "A_API_KEY")]),
        rt16b_table(&[rt16b_row("a", "https://u@a.example.com/v1/", "A_API_KEY")]),
        rt16b_table(&[rt16b_row("a", "https://a.example.com/v1/?x=1", "A_API_KEY")]),
        rt16b_table(&[rt16b_row("a", "https://a.example.com/v1/", "lowercase")]),
        rt16b_table(&[rt16b_row("a", "https://a.example.com/v1/", "A_KEY")]),
        rt16b_table(&[good.clone(), good.clone()]),
        rt16b_table(&[format!(
            "{good},\
             {{\"id\":\"b\",\"base_url\":\"https://b.example.com/v1/\",\"key_env\":\"B_API_KEY\",\
             \"default_model\":\"m\",\"api\":\"openai\",\"compat\":{{}},\"extra\":1}}"
        )]),
        rt16b_table(&[rt16b_row("a", "https://a.example.com/v1/", "A_API_KEY")
            .replace("\"api\":\"openai\"", "\"api\":\"grpc\"")]),
        rt16b_table(&[rt16b_row("a", "https://a.example.com/v1/", "A_API_KEY")
            .replace("\"compat\":{}", "\"compat\":{\"supportsStore\":\"yes\"}")]),
    ];
    for (index, text) in cases.iter().enumerate() {
        let error = provider_table_from_json(text).expect_err("bad row must fail");
        assert_eq!(
            reason_of(&error),
            "gateway_provider_table_invalid",
            "case {index}"
        );
    }
    assert!(provider_table_from_json("not json").is_err());
    assert!(provider_table_from_json("{}").is_err());
}

#[test]
fn rt16b_render_golden() {
    let table = provider_table().expect("production table");
    let text = render_oxllm_config(&table, &rt16b_valid_config(), &rt16b_keys(), &rt16b_knobs())
        .expect("render golden");
    let expected = "[server]\n\
     host = \"127.0.0.1\"\n\
     port = 9202\n\
     bind_family = \"ipv4\"\n\
     upstream_timeout_secs = 40\n\
     circuit_failure_threshold = 3\n\
     circuit_base_cooldown_secs = 60\n\
     rate_limit_fallback_secs = 30\n\
     \n\
     [[providers]]\n\
     name = \"groq\"\n\
     enabled = true\n\
     base_url = \"https://api.groq.com/openai/v1/\"\n\
     api_key = \"${GROQ_API_KEY}\"\n\
     models = [\"openai/gpt-oss-20b\"]\n\
     api = \"openai\"\n\
     \n\
     [[providers]]\n\
     name = \"nim\"\n\
     enabled = true\n\
     base_url = \"https://integrate.api.nvidia.com/v1/\"\n\
     api_key = \"${NIM_API_KEY}\"\n\
     models = [\"nvidia/nemotron-3.5-lightning-30b-a3b\"]\n\
     api = \"openai\"\n\
     \n\
     [[providers]]\n\
     name = \"gemini\"\n\
     enabled = true\n\
     base_url = \"https://generativelanguage.googleapis.com/v1beta/openai/\"\n\
     api_key = \"${GEMINI_API_KEY}\"\n\
     models = [\"gemini-3.1-flash-lite\"]\n\
     api = \"openai\"\n\
     [providers.compat]\n\
     supports_store = false\n\
     \n\
     [virtual_models]\n\
     wefton-free = [{ provider = \"groq\", model = \"openai/gpt-oss-20b\" }, \
     { provider = \"nim\", model = \"nvidia/nemotron-3.5-lightning-30b-a3b\" }, \
     { provider = \"gemini\", model = \"gemini-3.1-flash-lite\" }]\n";
    assert_eq!(text, expected);
}

#[test]
fn rt16b_render_filters_missing_keys() {
    let table = provider_table().expect("production table");
    let present = vec!["GROQ_API_KEY".to_string(), "NIM_API_KEY".to_string()];
    let text = render_oxllm_config(&table, &rt16b_valid_config(), &present, &rt16b_knobs())
        .expect("render filtered");
    assert!(text.contains("api_key = \"${GROQ_API_KEY}\""));
    assert!(text.contains("api_key = \"${NIM_API_KEY}\""));
    assert!(!text.contains("GEMINI_API_KEY"));
    assert!(!text.contains("gemini"));
    assert!(text.contains(
        "wefton-free = [{ provider = \"groq\", model = \"openai/gpt-oss-20b\" }, \
         { provider = \"nim\", model = \"nvidia/nemotron-3.5-lightning-30b-a3b\" }]"
    ));
}

#[test]
fn rt16b_render_refuses_single_provider() {
    let table = provider_table().expect("production table");
    for present in [vec!["GROQ_API_KEY".to_string()], Vec::<String>::new()] {
        let error = render_oxllm_config(&table, &rt16b_valid_config(), &present, &rt16b_knobs())
            .expect_err("single provider must fail");
        assert_eq!(reason_of(&error), "gateway_route_single_provider");
    }
    let mut config = rt16b_valid_config();
    config.providers = vec![
        GatewayProviderConfig {
            provider_id: "groq".to_string(),
            model_id: "openai/gpt-oss-20b".to_string(),
            per_provider_cap: None,
        },
        GatewayProviderConfig {
            provider_id: "groq".to_string(),
            model_id: "openai/gpt-oss-20b".to_string(),
            per_provider_cap: None,
        },
    ];
    let error = render_oxllm_config(
        &table,
        &config,
        &["GROQ_API_KEY".to_string(), "NIM_API_KEY".to_string()],
        &rt16b_knobs(),
    )
    .expect_err("duplicate provider must fail");
    assert_eq!(reason_of(&error), "gateway_route_single_provider");
}

#[test]
fn rt16b_no_key_value_can_appear() {
    let table = provider_table().expect("production table");
    let present = rt16b_keys();
    let sentinels: Vec<String> = present
        .iter()
        .map(|key| format!("SENTINEL-{key}-secret-value"))
        .collect();
    let text = render_oxllm_config(&table, &rt16b_valid_config(), &present, &rt16b_knobs())
        .expect("render sentinels");
    for key in &present {
        assert!(text.contains(&format!("${{{key}}}")));
    }
    for sentinel in &sentinels {
        assert!(!text.contains(sentinel), "key value leaked");
    }
    assert!(!text.contains("SENTINEL"));
}

#[test]
fn rt16b_no_provider_branch() {
    let mut table = provider_table().expect("production table");
    table.push(ProviderRow {
        id: "fake-test".to_string(),
        base_url: "https://fake-test.example.com/v1/".to_string(),
        key_env: "FAKE_TEST_API_KEY".to_string(),
        default_model: "fake/model".to_string(),
        api: "openai".to_string(),
        compat_supports_store: None,
    });
    let config = GatewayConfig {
        enabled: true,
        providers: vec![
            GatewayProviderConfig {
                provider_id: "fake-test".to_string(),
                model_id: "fake/model".to_string(),
                per_provider_cap: None,
            },
            GatewayProviderConfig {
                provider_id: "groq".to_string(),
                model_id: "openai/gpt-oss-20b".to_string(),
                per_provider_cap: None,
            },
            GatewayProviderConfig {
                provider_id: "nim".to_string(),
                model_id: "nvidia/nemotron-3.5-lightning-30b-a3b".to_string(),
                per_provider_cap: None,
            },
        ],
        monthly_cap: None,
    };
    let present = vec![
        "FAKE_TEST_API_KEY".to_string(),
        "GROQ_API_KEY".to_string(),
        "NIM_API_KEY".to_string(),
    ];
    let text = render_oxllm_config(&table, &config, &present, &rt16b_knobs()).expect("render fake");
    assert!(text.contains("name = \"fake-test\""));
    assert!(text.contains("api_key = \"${FAKE_TEST_API_KEY}\""));
    assert!(text.contains("{ provider = \"fake-test\", model = \"fake/model\" }"));
}
