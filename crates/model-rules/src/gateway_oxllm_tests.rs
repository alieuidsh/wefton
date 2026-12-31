use super::{
    ProviderRow, ServerKnobs, credential_looking, pi_compat_flags, provider_table,
    provider_table_from_json, render_oxllm_config, render_oxllm_config_with_discovered, toml_basic,
};
use crate::gateway_config::{GatewayConfig, GatewayProviderConfig};
use wefton_foundation::core_error::JsonValue;

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("no reason in {error:?} (details: {other:?})"),
    }
}

fn unit_row(id: &str, key_env: &str, default_model: &str) -> ProviderRow {
    ProviderRow {
        id: id.to_string(),
        base_url: "https://example.com/v1/".to_string(),
        key_env: key_env.to_string(),
        default_model: default_model.to_string(),
        api: "openai".to_string(),
        compat_supports_store: None,
    }
}

fn unit_config(entries: Vec<(&str, &str)>) -> GatewayConfig {
    GatewayConfig {
        enabled: true,
        providers: entries
            .into_iter()
            .map(|(provider_id, model_id)| GatewayProviderConfig {
                provider_id: provider_id.to_string(),
                model_id: model_id.to_string(),
                per_provider_cap: None,
            })
            .collect(),
        monthly_cap: None,
    }
}

fn unit_keys() -> Vec<String> {
    ["GROQ_API_KEY", "NIM_API_KEY"]
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn unit_knobs() -> ServerKnobs {
    ServerKnobs::with_port(9202)
}

#[test]
fn toml_basic_quotes_plain() {
    assert_eq!(toml_basic("groq"), "\"groq\"");
}

#[test]
fn toml_basic_escapes_quote_backslash_and_controls() {
    assert_eq!(toml_basic("a\"b\\c"), "\"a\\\"b\\\\c\"");
    assert_eq!(toml_basic("a\nb\rc\td"), "\"a\\nb\\rc\\td\"");
    assert_eq!(toml_basic("a\x07b"), "\"a\\u0007b\"");
}

#[test]
fn credential_looking_hits_names_and_values() {
    for text in [
        "api_key",
        "TOKEN",
        "clientSecret",
        "password",
        "bearer",
        "sk-live-abc",
        "AIzaSyD-example",
        "monkey",
    ] {
        assert!(credential_looking(text), "missed {text:?}");
    }
    for text in [
        "groq",
        "nim",
        "openrouter",
        "gemini",
        "openai/gpt-oss-20b",
        "50",
        "true",
    ] {
        assert!(!credential_looking(text), "false hit {text:?}");
    }
}

#[test]
fn knobs_default_breakers() {
    let knobs = super::ServerKnobs::with_port(9202);
    assert_eq!(knobs.port, 9202);
    assert_eq!(knobs.circuit_failure_threshold, 3);
    assert_eq!(knobs.circuit_base_cooldown_secs, 60);
    assert_eq!(knobs.rate_limit_fallback_secs, 30);
}

#[test]
fn render_refuses_unvalidated_row_key_env_injection() {
    let mut table = provider_table().expect("production table");
    let evil_key_env = "EVIL\"_API_KEY\nINJECTED";
    table.push(ProviderRow {
        id: "evil".to_string(),
        base_url: "https://evil.example.com/v1/".to_string(),
        key_env: evil_key_env.to_string(),
        default_model: "m".to_string(),
        api: "openai".to_string(),
        compat_supports_store: None,
    });
    let config = unit_config(vec![
        ("groq", "openai/gpt-oss-20b"),
        ("nim", "nvidia/nemotron-3.5-lightning-30b-a3b"),
    ]);
    let mut present = unit_keys();
    present.push(evil_key_env.to_string());
    let error = render_oxllm_config(&table, &config, &present, &unit_knobs())
        .expect_err("injected key_env row must fail");
    assert_eq!(reason_of(&error), "gateway_provider_table_invalid");
    assert!(format!("{error:?}").contains("gateway_provider_table_invalid"));
}

#[test]
fn render_refuses_credential_looking_model_id() {
    let table = provider_table().expect("production table");
    let config = unit_config(vec![
        ("groq", "sk-evil-secret-value"),
        ("nim", "nvidia/nemotron-3.5-lightning-30b-a3b"),
    ]);
    let error = render_oxllm_config(&table, &config, &unit_keys(), &unit_knobs())
        .expect_err("credential-looking model id must fail");
    assert_eq!(reason_of(&error), "gateway_config_secret");
}

#[test]
fn render_refuses_model_not_reviewed() {
    let table = provider_table().expect("production table");
    let config = unit_config(vec![
        ("groq", "nonexistent-model"),
        ("nim", "nvidia/nemotron-3.5-lightning-30b-a3b"),
    ]);
    let error =
        render_oxllm_config_with_discovered(&table, &config, &unit_keys(), &unit_knobs(), &[])
            .expect_err("unreviewed model id must fail");
    assert_eq!(reason_of(&error), "gateway_model_not_reviewed");
}

#[test]
fn render_accepts_discovered_model() {
    let table = provider_table().expect("production table");
    let config = unit_config(vec![
        ("groq", "custom-model-xyz"),
        ("nim", "nvidia/nemotron-3.5-lightning-30b-a3b"),
    ]);
    let discovered = vec![("groq".to_string(), "custom-model-xyz".to_string())];
    let text = render_oxllm_config_with_discovered(
        &table,
        &config,
        &unit_keys(),
        &unit_knobs(),
        &discovered,
    )
    .expect("discovered model renders");
    assert!(text.contains("models = [\"custom-model-xyz\"]"));
    assert!(text.contains("{ provider = \"groq\", model = \"custom-model-xyz\" }"));
}

#[test]
fn provider_table_refuses_bad_authority() {
    let table_json = |base_url: &str| {
        format!(
            "[{{\"id\":\"a\",\"base_url\":\"{base_url}\",\"key_env\":\"A_API_KEY\",\
             \"default_model\":\"m\",\"api\":\"openai\",\"compat\":{{}}}}]"
        )
    };
    for base_url in [
        "https://bad host/v1/",
        "https://a@b/v1/",
        "https://h:99999x/v1/",
        "http://h/v1/",
        "ftp://h/v1/",
    ] {
        let error =
            provider_table_from_json(&table_json(base_url)).expect_err("bad authority must fail");
        assert_eq!(
            reason_of(&error),
            "gateway_provider_table_invalid",
            "for {base_url}"
        );
    }
    assert!(provider_table_from_json(&table_json("https://h:443/v1/")).is_ok());
}

#[test]
fn provider_table_refuses_port_above_65535() {
    let table_json = |base_url: &str| {
        format!(
            "[{{\"id\":\"a\",\"base_url\":\"{base_url}\",\"key_env\":\"A_API_KEY\",\
             \"default_model\":\"m\",\"api\":\"openai\",\"compat\":{{}}}}]"
        )
    };
    for base_url in ["https://h:65536/v1/", "https://h:99999/v1/"] {
        let error =
            provider_table_from_json(&table_json(base_url)).expect_err("port >65535 must fail");
        assert_eq!(
            reason_of(&error),
            "gateway_provider_table_invalid",
            "for {base_url}"
        );
    }
    assert!(provider_table_from_json(&table_json("https://h:65535/v1/")).is_ok());
}

#[test]
fn render_output_is_valid_toml_for_hostile_values() {
    let hostile_default = "weird\"model\\x";
    let hostile_discovered = "line1\nline2\"q\\s";
    let table = vec![
        unit_row("a", "A_API_KEY", hostile_default),
        unit_row("b", "B_API_KEY", "plain"),
    ];
    let config = unit_config(vec![("a", hostile_default), ("b", hostile_discovered)]);
    let discovered = vec![("b".to_string(), hostile_discovered.to_string())];
    let present = vec!["A_API_KEY".to_string(), "B_API_KEY".to_string()];
    let text =
        render_oxllm_config_with_discovered(&table, &config, &present, &unit_knobs(), &discovered)
            .expect("hostile models render escaped");
    let escaped_default = "weird\\\"model\\\\x";
    let escaped_discovered = "line1\\nline2\\\"q\\\\s";
    let want_default = format!("models = [\"{escaped_default}\"]");
    assert!(text.contains(want_default.as_str()));
    assert!(
        !text.contains(hostile_default),
        "raw quote/backslash leaked"
    );
    let want_discovered = format!("models = [\"{escaped_discovered}\"]");
    assert!(text.contains(want_discovered.as_str()));
    let want_virtual = format!("{{ provider = \"b\", model = \"{escaped_discovered}\" }}");
    assert!(text.contains(want_virtual.as_str()));
    assert!(!text.contains(hostile_discovered), "raw newline leaked");
}

#[test]
fn render_refuses_credential_looking_base_url_path() {
    for url in [
        "https://api.groq.com/openai/v1/sk\x2dant-synthetic-credential-0001",
        "https://api.groq.com/openai/v1/AIzaSyD-synthetic-test-value-1",
        "https://api.groq.com/openai/v1/abc123def456ghi789jkl012",
    ] {
        let mut table = provider_table().expect("production table");
        table
            .iter_mut()
            .find(|row| row.id == "groq")
            .expect("groq row")
            .base_url = url.to_string();
        let config = unit_config(vec![
            ("groq", "openai/gpt-oss-20b"),
            ("nim", "nvidia/nemotron-3.5-lightning-30b-a3b"),
        ]);
        let error = render_oxllm_config(&table, &config, &unit_keys(), &unit_knobs())
            .expect_err("credential-looking base URL path must fail");
        assert_eq!(reason_of(&error), "gateway_provider_table_invalid");
        let debug = format!("{error:?}");
        assert!(!debug.contains("synthetic"), "value leaked: {debug}");
        assert!(!debug.contains(url), "value leaked");
        assert!(!error.message.contains("synthetic"), "value leaked");
    }
}

#[test]
fn compat_flags_follow_table_data() {
    let table = provider_table().unwrap();
    assert_eq!(
        pi_compat_flags(&table, "gemini"),
        Some(super::PiCompatFlags {
            supports_store: Some(false),
        })
    );
    assert_eq!(
        pi_compat_flags(&table, "groq"),
        Some(super::PiCompatFlags {
            supports_store: None,
        })
    );
    assert_eq!(pi_compat_flags(&table, "no-such-provider"), None);
}

#[test]
fn provider_row_accepts_the_anthropic_wire_format() {
    let rows = provider_table_from_json(
        r#"[{"id":"anthropic","base_url":"https://api.anthropic.com/v1/","key_env":"ANTHROPIC_API_KEY","default_model":"claude-haiku-4-5-20251001","api":"anthropic","compat":{}}]"#,
    )
    .expect("anthropic row parses");
    assert_eq!(rows[0].api, "anthropic");
    let bad = provider_table_from_json(
        r#"[{"id":"x","base_url":"https://example.com/v1/","key_env":"X_API_KEY","default_model":"m","api":"grpc","compat":{}}]"#,
    )
    .expect_err("unknown wire format must fail");
    assert_eq!(reason_of(&bad), "gateway_provider_table_invalid");
}

#[test]
fn production_table_names_the_anthropic_provider() {
    let table = provider_table().unwrap();
    let row = table
        .iter()
        .find(|row| row.id == "anthropic")
        .expect("anthropic row");
    assert_eq!(row.api, "anthropic");
    assert_eq!(row.key_env, "ANTHROPIC_API_KEY");
}
