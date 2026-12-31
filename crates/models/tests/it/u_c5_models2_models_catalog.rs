use std::time::{SystemTime, UNIX_EPOCH};

use wefton_feature_ports::model_choice::{Tier, TierOverride};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::CatalogEntry;
use wefton_model_rules::prices::{ModelPrice, PriceVerified};
use wefton_models::models_catalog::*;

const SCALE: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

const MUSE_HELP: &str = "      --reasoning-effort <EFFORT>
          Reasoning effort (none|minimal|low|medium|high|xhigh|max|ultra)

  -h, --help";

const COPILOT_HELP: &str = "  --model <model>                     Set the AI model to use (use 'auto' to let Copilot pick)
  --reasoning-effort <level>          Set the reasoning effort level
                                      [possible values: none, minimal, low, medium, high, xhigh, max]
  --resume";

const MUSE_REAL_HELP: &str = "  -c, --config <KEY=VALUE>
          Set one setting for this run (repeatable; values are JSON).
      --reasoning-effort <EFFORT>
          Meta reasoning effort: none|minimal|low|medium|high|xhigh|max|ultra
          (default: high; alias: --effort)
      --base-url <URL>
          Override the Meta provider base URL";

const COPILOT_REAL_HELP: &str = "      --model <model>
          Set the AI model to use (use 'auto' to let Copilot pick
          automatically)
      --reasoning-effort <level>
          Set the reasoning effort level [possible values: none, minimal, low, medium, high, xhigh, max]
      --resume
          Resume a previous session";

const SLUG_JSON: &str = r#"{
  "models": [
    {
      "slug": "sample-alpha",
      "display_name": "SAMPLE-Alpha",
      "visibility": "list",
      "supported_reasoning_levels": [
        { "effort": "low" },
        { "effort": "high" },
        { "effort": "low" }
      ]
    },
    {
      "slug": "sample-hidden",
      "display_name": "Sample Hidden",
      "visibility": "hide",
      "supported_reasoning_levels": [{ "effort": "low" }]
    },
    {
      "slug": "sample-beta",
      "display_name": "Sample-Beta"
    },
    {
      "display_name": "Missing Slug",
      "supported_reasoning_levels": []
    }
  ]
}"#;

const PI_TABLE: &str = "provider   model                       context  max-out  thinking  images
anthropic  claude-fable-5              1M       128K     yes       yes
anthropic  claude-fable-5-1            1M       128K     yes       yes
anthropic  claude-haiku-4-5            200K     64K      yes       yes
anthropic  claude-haiku-4-5-20251001   200K     64K      yes       yes
anthropic  claude-haiku-5-5            1M       128K     yes       yes
anthropic  claude-opus-4-5             200K     64K      yes       yes
anthropic  claude-opus-4-5-20251101    200K     64K      yes       yes
anthropic  claude-opus-4-6             1M       128K     yes       yes
anthropic  claude-opus-4-7             1M       128K     yes       yes
anthropic  claude-opus-4-8             1M       128K     yes       yes
anthropic  claude-opus-5               1M       128K     yes       yes
anthropic  claude-opus-5-5             1M       128K     yes       yes
anthropic  claude-sonnet-4-5           200K     64K      yes       yes
anthropic  claude-sonnet-4-5-20250929  200K     64K      yes       yes
anthropic  claude-sonnet-4-6           1M       128K     yes       yes
anthropic  claude-sonnet-5             1M       128K     yes       yes
anthropic  claude-sonnet-5-5           1M       128K     yes       yes
";

const PI_NO_KEY: &str =
    "No models available. Use /login to log into a provider via OAuth or API key. See:
  /sandbox/node_modules/@earendil-works/pi-coding-agent/docs/providers.md
  /sandbox/node_modules/@earendil-works/pi-coding-agent/docs/models.md
";

const PROVIDER_JSON: &str = "sample/one
{
  \"id\": \"one\",
  \"providerID\": \"sample\",
  \"name\": \"One\",
  \"cost\": {\"input\": 0, \"output\": 0, \"cache\": {\"read\": 0}},
  \"limit\": {},
  \"capabilities\": {}
}
sample/two
{\"id\":\"two\",\"cost\":{\"input\":0,\"output\":1}}
sample/three
{\"id\":\"three\"}
";

#[test]
fn g8_effort_scale_constant() {
    assert_eq!(
        effort_scale(),
        SCALE
            .iter()
            .map(|level| level.to_string())
            .collect::<Vec<_>>()
    );
}

#[test]
fn g8_effort_pipe_form_drops_above_max() {
    assert_eq!(parse_effort_levels(MUSE_HELP), Some(strings(&SCALE)));
}

#[test]
fn g8_effort_possible_values_form() {
    assert_eq!(parse_effort_levels(COPILOT_HELP), Some(strings(&SCALE)));
}

#[test]
fn g8_effort_none_without_list() {
    assert_eq!(
        parse_effort_levels("  --reasoning-effort <EFFORT>\n\n  --other"),
        None
    );
    assert_eq!(parse_effort_levels("nothing here"), None);
}

#[test]
fn g8_effort_real_help_texts() {
    assert_eq!(parse_effort_levels(MUSE_REAL_HELP), Some(strings(&SCALE)));
    assert_eq!(
        parse_effort_levels(COPILOT_REAL_HELP),
        Some(strings(&SCALE))
    );
}

#[test]
fn g8_effort_blank_line_before_values() {
    let text = "  --reasoning-effort <E>\n\n          Effort (low|high)\n  --other <x>";
    assert_eq!(parse_effort_levels(text), Some(strings(&["low", "high"])));
}

#[test]
fn g8_effort_no_brackets_form() {
    let text = "  --effort <level>  possible values: low, medium, high";
    assert_eq!(
        parse_effort_levels(text),
        Some(strings(&["low", "medium", "high"]))
    );
}

#[test]
fn g8_effort_closing_parenthesis_form() {
    let text = "  --effort <level>  (possible values: low, medium, high)";
    assert_eq!(
        parse_effort_levels(text),
        Some(strings(&["low", "medium", "high"]))
    );
}

#[test]
fn g8_effort_one_of_form() {
    let text = "  -e, --effort <level>\n      one of low|high";
    assert_eq!(parse_effort_levels(text), Some(strings(&["low", "high"])));
}

#[test]
fn g8_effort_lookalike_option_none() {
    assert_eq!(
        parse_effort_levels("  --effort-scale <x>  (low|medium|high)"),
        None
    );
}

#[test]
fn g8_effort_next_option_values_not_read() {
    assert_eq!(
        parse_effort_levels("  --reasoning-effort <E>\n  --other <x>  (low|high)"),
        None
    );
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn catalog_entry(cli: &str, model: &str, efforts: &[&str], cli_id: Option<&str>) -> CatalogEntry {
    CatalogEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts: efforts.iter().map(|level| level.to_string()).collect(),
        cli_id: cli_id.map(str::to_string),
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

fn found(cli: &str, model: &str, efforts: &[&str], cli_id: &str) -> DiscoveredEntry {
    DiscoveredEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts: efforts.iter().map(|level| level.to_string()).collect(),
        cli_id: cli_id.to_string(),
        free: None,
        raw_observations: Vec::new(),
        probed_binary_hash: None,
        probed_sign_in: None,
        levels_source: None,
    }
}

fn at(millis: u64) -> SystemTime {
    UNIX_EPOCH + std::time::Duration::from_millis(millis)
}

fn refusal<T>(result: Result<T, WeftonError>) -> WeftonError {
    match result {
        Ok(_) => panic!("expected a refusal, got Ok"),
        Err(error) => error,
    }
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::from("<none>"),
    }
}

#[test]
fn edge_effort_levels_empty() {
    assert_eq!(parse_effort_levels(""), None);
}

#[test]
fn edge_discovery_parser_empty() {
    let error = refusal(discovery_parser(""));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_parser_unknown");
}

#[test]
fn edge_discovery_parser_whitespace() {
    let error = refusal(discovery_parser("   "));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_parser_unknown");
}

#[test]
fn edge_discovery_parser_negative_name() {
    let error = refusal(discovery_parser("-1"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_parser_unknown");
}

#[test]
fn edge_discovery_parser_non_ascii_name() {
    let error = refusal(discovery_parser("模型"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_parser_unknown");
}

#[test]
fn edge_effort_levels_whitespace() {
    assert_eq!(parse_effort_levels(" \n\t "), None);
}

#[test]
fn edge_effort_levels_zero_text() {
    assert_eq!(parse_effort_levels("0"), None);
}

#[test]
fn edge_effort_levels_negative_text() {
    assert_eq!(parse_effort_levels("--effort -1"), None);
}

#[test]
fn edge_effort_levels_non_ascii() {
    assert_eq!(parse_effort_levels("--effort (低|高)"), None);
}

#[test]
fn edge_effort_levels_duplicate_values() {
    assert_eq!(
        parse_effort_levels("--effort (low|high|low)"),
        Some(strings(&["low", "high"]))
    );
}

#[test]
fn edge_discovery_parser_valid_output() {
    assert!(matches!(
        discovery_parser("pi-model-table"),
        Ok(DiscoveryParser::ModelTable)
    ));
}

#[test]
fn edge_parse_discovery_valid_parser() {
    let entries = parse_discovery(DiscoveryParser::ModelTable, PI_TABLE, "pi")
        .unwrap_or_else(|_| panic!("the model table parses"));
    assert_eq!(entries.len(), 17);
    assert_eq!(entries[0].cli_id, "anthropic/claude-fable-5");
}

#[test]
fn edge_parse_discovery_whitespace_cli() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/model",
        " \t ",
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_cli_invalid");
}

#[test]
fn edge_parse_discovery_zero_cli() {
    let entries = parse_discovery(DiscoveryParser::ProviderModelLines, "sample/model", "0")
        .unwrap_or_else(|_| panic!("non-empty cli values are accepted"));
    assert_eq!(entries[0].cli, "0");
}

#[test]
fn edge_parse_discovery_negative_cli() {
    let entries = parse_discovery(DiscoveryParser::ProviderModelLines, "sample/model", "-1")
        .unwrap_or_else(|_| panic!("non-empty cli values are accepted"));
    assert_eq!(entries[0].cli, "-1");
}

#[test]
fn edge_parse_discovery_non_ascii_cli() {
    let entries = parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/model",
        "模型 cli",
    )
    .unwrap_or_else(|_| panic!("non-empty cli values are accepted"));
    assert_eq!(entries[0].cli, "模型 cli");
}

#[test]
fn edge_parse_discovery_whitespace_text() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        " \n\t ",
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn edge_parse_discovery_zero_text() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "0",
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn edge_parse_discovery_extra_field() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/model extra",
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn edge_parse_discovery_unknown_model_id() {
    let entries = parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "unregistered/new-model",
        "sample",
    )
    .unwrap_or_else(|_| panic!("provider model identifiers remain discoverable"));
    assert_eq!(entries[0].model, "unregistered/new-model");
}

#[test]
fn edge_parse_discovery_negative_id() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "-model",
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn edge_parse_discovery_non_ascii_id() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/模型",
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn edge_parse_discovery_duplicate_models() {
    let entries = parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/model\nsample/model",
        "sample",
    )
    .unwrap_or_else(|_| panic!("duplicate provider model lines parse"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].cli_id, "sample/model");
}

#[test]
fn edge_parse_discovery_valid_text() {
    let entries = parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "sample/new-model",
        "sample",
    )
    .unwrap_or_else(|_| panic!("the provider model line parses"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].model, "sample/new-model");
}

#[test]
fn g8_discovery_parser_known_names() {
    assert!(matches!(
        discovery_parser("pi-model-table"),
        Ok(DiscoveryParser::ModelTable)
    ));
    assert!(matches!(
        discovery_parser("id-label-lines"),
        Ok(DiscoveryParser::IdLabelLines)
    ));
    assert!(matches!(
        discovery_parser("bullet-model-lines"),
        Ok(DiscoveryParser::BulletModelLines)
    ));
    assert!(matches!(
        discovery_parser("slug-json-models"),
        Ok(DiscoveryParser::SlugJsonModels)
    ));
    assert!(matches!(
        discovery_parser("tab-effort-lines"),
        Ok(DiscoveryParser::TabEffortLines)
    ));
    assert!(matches!(
        discovery_parser("provider-model-lines"),
        Ok(DiscoveryParser::ProviderModelLines)
    ));
    assert!(matches!(
        discovery_parser("provider-json-details"),
        Ok(DiscoveryParser::ProviderJsonDetails)
    ));
}

#[test]
fn g8_discovery_parser_unknown_refused() {
    let error = refusal(discovery_parser("nope"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_parser_unknown");
}

#[test]
fn g8_parse_empty_cli_refused() {
    let listing = "sample-3.8-quick-high\tSample 3.8 Quick (High)\n";
    let error = refusal(parse_discovery(
        DiscoveryParser::TabEffortLines,
        listing,
        "",
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "discovery_cli_invalid");
}

#[test]
fn g8_parse_slug_json_lists_visible() {
    let entries = parse_discovery(DiscoveryParser::SlugJsonModels, SLUG_JSON, "sample-runtime");
    let entries = entries.unwrap_or_else(|_| panic!("the slug list must parse"));
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].cli, "sample-runtime");
    assert_eq!(entries[0].model, "sample alpha");
    assert_eq!(entries[0].efforts, strings(&["low", "high"]));
    assert_eq!(entries[0].cli_id, "sample-alpha");
    assert_eq!(entries[1].model, "sample beta");
    assert!(entries[1].efforts.is_empty());
    assert_eq!(entries[1].cli_id, "sample-beta");
}

#[test]
fn g8_parse_slug_json_hidden_only_refused() {
    let text = r#"{"models":[{"slug":"sample-hidden","visibility":"hide"}]}"#;
    let error = refusal(parse_discovery(
        DiscoveryParser::SlugJsonModels,
        text,
        "sample",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn g8_parse_slug_json_bad_shapes_refused() {
    for text in ["not json", "{\"models\": 3}", "[]", ""] {
        let error = refusal(parse_discovery(
            DiscoveryParser::SlugJsonModels,
            text,
            "sample",
        ));
        assert_eq!(reason(&error), "discovery_parse_failed", "input {text:?}");
    }
}

#[test]
fn g8_parse_refusal_does_not_echo_output() {
    let error = refusal(parse_discovery(
        DiscoveryParser::SlugJsonModels,
        "secret-output-text",
        "sample",
    ));
    assert!(error.message.contains("slug-json-models"));
    assert!(!error.message.contains("secret-output-text"));
}

#[test]
fn g8_parse_tab_effort_groups_by_base_id() {
    let text = "Model\tLabel\n\
        sample-3.8-quick-high\tSample 3.8 Quick (High)\n\
        sample-3.8-quick-low\tSample 3.8 Quick (Low)\n\
        model-oss-120b-medium\tModel-oss 120b (Medium)\n\
        some-model-without-suffix\tSome Model";
    let entries = parse_discovery(DiscoveryParser::TabEffortLines, text, "secondary");
    let entries = entries.unwrap_or_else(|_| panic!("the tab listing must parse"));
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].model, "label");
    assert_eq!(entries[0].efforts, strings(&[]));
    assert_eq!(entries[0].cli_id, "Model");
    assert_eq!(entries[1].model, "sample 3.8 quick");
    assert_eq!(entries[1].efforts, strings(&["high", "low"]));
    assert_eq!(entries[1].cli_id, "sample-3.8-quick");
    assert_eq!(entries[2].model, "model-oss 120b (medium)");
    assert_eq!(entries[2].efforts, strings(&[]));
    assert_eq!(entries[2].cli_id, "model-oss-120b-medium");
    assert_eq!(entries[3].model, "some model");
    assert_eq!(entries[3].efforts, strings(&[]));
    assert_eq!(entries[3].cli_id, "some-model-without-suffix");
}

#[test]
fn g8_parse_tab_effort_no_tab_line_refused() {
    let error = refusal(parse_discovery(
        DiscoveryParser::TabEffortLines,
        "Fetching available models...\n",
        "x",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn g8_parse_provider_lines() {
    let text =
        "test-provider/test-model\n\ntest-provider/model with spaces\ntest-provider/model-b\n";
    let entries = parse_discovery(DiscoveryParser::ProviderModelLines, text, "test-provider");
    let entries = entries.unwrap_or_else(|_| panic!("the provider lines must parse"));
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].model, "test-provider/test-model");
    assert!(entries[0].efforts.is_empty());
    assert_eq!(entries[0].cli_id, "test-provider/test-model");
    assert_eq!(entries[1].model, "test-provider/model-b");
    assert_eq!(entries[1].cli_id, "test-provider/model-b");
}

#[test]
fn g8_parse_provider_lines_no_usable_refused() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderModelLines,
        "\n  \nno-slash\n",
        "x",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn g8_parse_refuses_paths_and_urls() {
    let documents = [
        "/opt/wefton-core/node_modules/example/docs/providers.md",
        "docs/models.md",
        "https://example.org/models",
        "C:\\docs\\models.md",
    ];
    for document in documents {
        let parsers = [
            DiscoveryParser::ProviderModelLines,
            DiscoveryParser::ProviderJsonDetails,
            DiscoveryParser::SlugJsonModels,
            DiscoveryParser::TabEffortLines,
            DiscoveryParser::IdLabelLines,
        ];
        for parser in parsers {
            let error = refusal(parse_discovery(parser, document, "example"));
            assert_eq!(
                reason(&error),
                "discovery_parse_failed",
                "document {document}"
            );
        }
    }
}

#[test]
fn g8_parse_refuses_help_output() {
    let help = "Usage: example [options]\nprovider/model\nOptions:\n--help";
    for parser in [
        DiscoveryParser::ProviderModelLines,
        DiscoveryParser::TabEffortLines,
        DiscoveryParser::IdLabelLines,
        DiscoveryParser::BulletModelLines,
        DiscoveryParser::ProviderJsonDetails,
    ] {
        let error = refusal(parse_discovery(parser, help, "example"));
        assert_eq!(reason(&error), "discovery_parse_failed");
    }
}

#[test]
fn g8_parse_bullet_lines() {
    let text = "You are logged in with example.com.\nDefault model: example-4.7\nAvailable models:\n\
        * example-4.7 (default)\n- example-4.7-build-fast\n- example-4.6\n- example-4.5";
    let entries = parse_discovery(DiscoveryParser::BulletModelLines, text, "example");
    let ids: Vec<String> = entries
        .unwrap_or_else(|_| panic!("the bullets must parse"))
        .into_iter()
        .map(|e| e.cli_id)
        .collect();
    assert_eq!(
        ids,
        strings(&[
            "example-4.7",
            "example-4.7-build-fast",
            "example-4.6",
            "example-4.5"
        ])
    );
}

#[test]
fn g8_parse_bullet_not_authenticated_refused() {
    let error = refusal(parse_discovery(
        DiscoveryParser::BulletModelLines,
        "You are not authenticated.\n",
        "x",
    ));
    assert_eq!(reason(&error), "discovery_parse_failed");
}

#[test]
fn g8_parse_pi_table_17_rows() {
    let entries = parse_discovery(DiscoveryParser::ModelTable, PI_TABLE, "pi");
    let entries = entries.unwrap_or_else(|_| panic!("the pi table must parse"));
    assert_eq!(entries.len(), 17);
    assert_eq!(entries[0].cli_id, "anthropic/claude-fable-5");
    assert!(
        entries
            .iter()
            .all(|e| e.cli_id.contains('/') && !e.cli_id.contains("docs"))
    );
}

#[test]
fn g8_parse_pi_no_key_not_usable() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ModelTable,
        PI_NO_KEY,
        "pi",
    ));
    assert_eq!(reason(&error), "pi_no_models");
    assert!(error.message.contains("API route") && error.message.contains("API 路由"));
    assert!(!error.message.contains("/sandbox"));
}

#[test]
fn g8_parse_pi_header_or_help_not_usable() {
    let header = "provider   model                       context  max-out  thinking  images";
    for text in [
        header.to_string(),
        format!("Usage: pi\n{header}"),
        format!("{header}\nsample docs/models.md 1M 64K yes yes"),
    ] {
        let error = refusal(parse_discovery(DiscoveryParser::ModelTable, &text, "pi"));
        assert!(error.message.contains("not usable"), "input {text:?}");
    }
}

#[test]
fn g8_parse_provider_json_free_flags() {
    let entries = parse_discovery(
        DiscoveryParser::ProviderJsonDetails,
        PROVIDER_JSON,
        "sample",
    );
    let entries = entries.unwrap_or_else(|_| panic!("the provider details must parse"));
    let ids: Vec<&str> = entries.iter().map(|e| e.cli_id.as_str()).collect();
    assert_eq!(ids, ["sample/one", "sample/two", "sample/three"]);
    let flags: Vec<Option<bool>> = entries.iter().map(|e| e.free).collect();
    assert_eq!(flags, [Some(true), Some(false), Some(false)]);
}

#[test]
fn g8_parse_provider_json_bad_json_refused() {
    let error = refusal(parse_discovery(
        DiscoveryParser::ProviderJsonDetails,
        "sample/one\n{bad",
        "sample",
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn g8_parse_provider_json_id_mismatch_not_free() {
    let text = "sample/one\n{\"id\":\"other\",\"providerID\":\"sample\",\"cost\":{\"input\":0,\"output\":0}}";
    let entries = parse_discovery(DiscoveryParser::ProviderJsonDetails, text, "sample");
    assert_eq!(
        entries.unwrap_or_else(|_| panic!("parses"))[0].free,
        Some(false)
    );
}

#[test]
fn g8_parse_provider_json_wrong_provider_not_free() {
    let text = "sample/one\n{\"id\":\"sample/one\",\"providerID\":\"other\",\"cost\":{\"input\":0,\"output\":0}}";
    let entries = parse_discovery(DiscoveryParser::ProviderJsonDetails, text, "sample");
    assert_eq!(
        entries.unwrap_or_else(|_| panic!("parses"))[0].free,
        Some(false)
    );
}

#[test]
fn g8_parse_provider_json_duplicate_not_free() {
    let text = "sample/one\n{\"id\":\"one\",\"providerID\":\"sample\",\"cost\":{\"input\":0,\"output\":0}}\n\
        sample/one\n{\"id\":\"one\",\"providerID\":\"sample\",\"cost\":{\"input\":1,\"output\":0}}";
    let entries = parse_discovery(DiscoveryParser::ProviderJsonDetails, text, "sample");
    assert_eq!(entries.unwrap_or_else(|_| panic!("parses")).len(), 1);
    let entries = parse_discovery(DiscoveryParser::ProviderJsonDetails, text, "sample");
    assert_eq!(
        entries.unwrap_or_else(|_| panic!("parses"))[0].free,
        Some(false)
    );
}

#[test]
fn g8_diff_added_updated_unchanged() {
    let catalog = [
        catalog_entry(
            "codex",
            "model6 light",
            &["low", "medium", "high", "xhigh", "max"],
            Some("model-6-light"),
        ),
        catalog_entry("codex", "model6 extended", &["low"], None),
        catalog_entry(
            "secondary",
            "sample 3.8 quick",
            &["high", "low", "medium"],
            Some("sample-3.8-quick"),
        ),
    ];
    let discovered = [
        found("codex", "MODEL-6-Light", &["medium"], "model-6-light"),
        found("codex", "model 6 sol", &["low"], "model-6-sol"),
        found(
            "secondary",
            "sample 3.8 quick",
            &["high", "low", "medium"],
            "sample-3.8-quick",
        ),
    ];
    let diff = diff_catalog(&catalog, &discovered);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].model, "model 6 sol");
    assert_eq!(diff.updated.len(), 1);
    let update = &diff.updated[0];
    assert!(matches!(
        update.changed.as_slice(),
        [CatalogChangedField::Efforts]
    ));
    assert_eq!(update.after.model, "model6 light");
    assert_eq!(update.after.efforts, strings(&["medium"]));
    assert_eq!(diff.unchanged.len(), 1);
    assert_eq!(diff.unchanged[0].model, "sample 3.8 quick");
}

#[test]
fn g8_diff_cli_id_update() {
    let catalog = [catalog_entry("codex", "model6 extended", &["low"], None)];
    let discovered = [found(
        "codex",
        "model6 extended",
        &["low"],
        "model-6-extended",
    )];
    let diff = diff_catalog(&catalog, &discovered);
    assert_eq!(diff.updated.len(), 1);
    let update = &diff.updated[0];
    assert!(matches!(
        update.changed.as_slice(),
        [CatalogChangedField::CliId]
    ));
    assert_eq!(update.after.cli_id.as_deref(), Some("model-6-extended"));
    assert_eq!(update.after.efforts, strings(&["low"]));
}

#[test]
fn g8_diff_empty_discovery_flags_nothing() {
    let catalog = [catalog_entry("codex", "model6 light", &["low"], Some("a"))];
    let diff = diff_catalog(&catalog, &[]);
    assert!(
        diff.added.is_empty()
            && diff.updated.is_empty()
            && diff.unchanged.is_empty()
            && diff.missing.is_empty()
    );
}

#[test]
fn g8_diff_missing_only_for_discovered_cli() {
    let catalog = [
        catalog_entry("codex", "model6 light", &["low"], Some("model-6-light")),
        catalog_entry(
            "codex",
            "model6 extended",
            &["low"],
            Some("model-6-extended"),
        ),
        catalog_entry(
            "secondary",
            "sample 3.8 quick",
            &["low"],
            Some("sample-3.8-quick"),
        ),
    ];
    let discovered = [found("codex", "MODEL-6-Light", &["low"], "model-6-light")];
    let diff = diff_catalog(&catalog, &discovered);
    assert_eq!(diff.missing.len(), 1);
    assert_eq!(diff.missing[0].model, "model6 extended");
    assert_eq!(apply_diff(&catalog, &diff).len(), catalog.len());
}

#[test]
fn g8_apply_diff_order_replace_append() {
    let catalog = [
        catalog_entry("codex", "model6 light", &["low"], Some("model-6-light")),
        catalog_entry(
            "codex",
            "model6 extended",
            &["low"],
            Some("model-6-extended"),
        ),
        catalog_entry(
            "secondary",
            "sample 3.8 quick",
            &["low"],
            Some("sample-3.8-quick"),
        ),
    ];
    let discovered = [
        found("codex", "model 6 sol", &["low"], "model-6-sol"),
        found("codex", "MODEL-6-Light", &["medium"], "model-6-light"),
    ];
    let diff = diff_catalog(&catalog, &discovered);
    let next = apply_diff(&catalog, &diff);
    let models: Vec<&str> = next.iter().map(|entry| entry.model.as_str()).collect();
    assert_eq!(
        models,
        [
            "model6 light",
            "model6 extended",
            "sample 3.8 quick",
            "model 6 sol"
        ]
    );
    assert_eq!(next[0].efforts, strings(&["medium"]));
    assert_eq!(catalog[0].efforts, strings(&["low"]));
}

#[test]
fn t03_diff_reordered_efforts_not_updated() {
    let mut catalog = [catalog_entry(
        "codex",
        "model6 light",
        &["medium", "high"],
        Some("a"),
    )];
    catalog[0].price = Some(ModelPrice {
        input_per_mtok: 1.5,
        cached_input_per_mtok: None,
        output_per_mtok: 2.5,
        currency: "USD".to_string(),
        source: "fixture".to_string(),
        fetched_at: "2026-11-09T00:00:00.000Z".to_string(),
        verified: PriceVerified::Yes,
    });
    let discovered = [found("codex", "model6 light", &["high", "medium"], "a")];
    let diff = diff_catalog(&catalog, &discovered);
    assert!(diff.updated.is_empty());
    assert_eq!(diff.unchanged.len(), 1);
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next[0].efforts, strings(&["medium", "high"]));
    assert_eq!(next[0].price.as_ref().map(|p| p.input_per_mtok), Some(1.5));
}

#[test]
fn t04_diff_cli_id_and_efforts_update() {
    let mut catalog = [catalog_entry(
        "codex",
        "model6 light",
        &["medium", "high"],
        Some("a"),
    )];
    catalog[0].tier_override = Some(TierOverride {
        tier: Tier::Top,
        actor: "human:H".to_string(),
        changed_at: at(1),
        reason: "review capability".to_string(),
        policy_revision: 8,
        event_id: "a8".to_string(),
    });
    catalog[0].price = Some(ModelPrice {
        input_per_mtok: 1.0,
        cached_input_per_mtok: None,
        output_per_mtok: 2.0,
        currency: "USD".to_string(),
        source: "fixture".to_string(),
        fetched_at: "2026-11-09T00:00:00.000Z".to_string(),
        verified: PriceVerified::No,
    });
    let discovered = [found("codex", "model6 light", &["low", "high"], "a2")];
    let diff = diff_catalog(&catalog, &discovered);
    assert_eq!(diff.updated.len(), 1);
    assert!(matches!(
        diff.updated[0].changed.as_slice(),
        [CatalogChangedField::CliId, CatalogChangedField::Efforts]
    ));
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next[0].cli_id.as_deref(), Some("a2"));
    assert_eq!(next[0].efforts, strings(&["low", "high"]));
    assert!(next[0].tier_override.is_some());
    assert!(next[0].price.is_some());
}

#[test]
fn t07_reappeared_model_has_no_stale_override() {
    let catalog: [CatalogEntry; 0] = [];
    let discovered = [found("codex", "model-u", &["low"], "model-u")];
    let diff = diff_catalog(&catalog, &discovered);
    assert_eq!(diff.added.len(), 1);
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next.len(), 1);
    assert!(next[0].tier_override.is_none());
}

#[test]
fn grok_model_list_with_unrecognized_row_fails_as_a_whole() {
    let text = "You are logged in.\nDefault model: good-1\nAvailable models:\n * good-1 (default)\n - custom/provider\n";
    assert!(parse_discovery(DiscoveryParser::BulletModelLines, text, "grok").is_err());
    let logged_out = "You are not authenticated.\nAvailable models:\n * good-1 (default)\n";
    assert!(parse_discovery(DiscoveryParser::BulletModelLines, logged_out, "grok").is_err());
}

#[test]
fn agy_models_parses_documented_rows_and_rejects_partial_output() {
    let listing = "gemini-4-neon-xhigh   Gemini Neon (XHigh)\ngemini-4-neon-high   Gemini Neon (High)\ngemini-pro-orchestrator   Orchestrator (Carbon)\n";
    let entries =
        parse_discovery(discovery_parser("agy-model-lines").unwrap(), listing, "agy").unwrap();
    let neon = entries
        .iter()
        .find(|e| e.cli_id == "gemini-4-neon")
        .unwrap();
    assert!(neon.efforts.contains(&"xhigh".to_string()));
    assert!(neon.efforts.contains(&"high".to_string()));
    assert!(
        entries
            .iter()
            .any(|e| e.cli_id == "gemini-pro-orchestrator")
    );
    assert!(
        parse_discovery(
            discovery_parser("agy-model-lines").unwrap(),
            &format!("{listing}garbled\n"),
            "agy"
        )
        .is_err()
    );
}
