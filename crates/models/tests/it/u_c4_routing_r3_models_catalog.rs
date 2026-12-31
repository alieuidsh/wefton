use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_models::models_catalog::{DiscoveryParser, apply_diff, diff_catalog, parse_discovery};

type Expected<'a> = (
    &'a str,
    &'a str,
    &'a [&'a str],
    &'a [(&'a str, Option<&'a str>, &'a str)],
);

fn check_tab(text: &str, expected: &[Expected<'_>]) {
    let rows =
        parse_discovery(DiscoveryParser::TabEffortLines, text, "fixture").expect("valid fixture");
    assert_eq!(rows.len(), expected.len());
    for (row, (model, id, efforts, observations)) in rows.iter().zip(expected) {
        assert_eq!(row.model.as_str(), *model);
        assert_eq!(row.cli_id.as_str(), *id);
        assert_eq!(
            row.efforts.iter().map(String::as_str).collect::<Vec<_>>(),
            *efforts
        );
        assert_eq!(
            row.raw_observations
                .iter()
                .map(|(base, effort, raw)| (base.as_str(), effort.as_deref(), raw.as_str()))
                .collect::<Vec<_>>(),
            *observations
        );
    }
}

fn check_failure(parser: DiscoveryParser, text: &str, name: &str) {
    let error = match parse_discovery(parser, text, "fixture") {
        Ok(_) => panic!("expected parse failure"),
        Err(error) => error,
    };
    assert!(error.code == ErrorCode::InvalidInput);
    assert!(
        error.message
            == format!(
                "the model list from parser {name} is not usable (reason: discovery_parse_failed)"
            )
    );
    assert_eq!(error.details.len(), 1);
    assert!(
        matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "discovery_parse_failed")
    );
    assert!(!error.message.contains("secret-output-text"));
    assert!(
        !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason.contains("secret-output-text"))
    );
}

#[test]
fn r3_shared_raw_ids_reach_catalog() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "base-a-low\tShared (Low)\nbase-b-high\tShared (High)",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].model, "shared (low)");
    assert_eq!(rows[0].cli_id, "base-a-low");
    assert!(rows[0].efforts.is_empty());
    assert_eq!(rows[1].model, "shared (high)");
    assert_eq!(rows[1].cli_id, "base-b-high");
    let catalog = apply_diff(&[], &diff_catalog(&[], &rows));
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0].cli, "fixture");
    assert_eq!(catalog[0].cli_id.as_deref(), Some("base-a-low"));
    assert_eq!(catalog[1].cli_id.as_deref(), Some("base-b-high"));
    assert_eq!(catalog[0].raw_ids, ["base-a-low"]);
    assert_eq!(catalog[1].raw_ids, ["base-b-high"]);
}

#[test]
fn r3_plain_id_has_no_effort() {
    let rows = parse_discovery(DiscoveryParser::TabEffortLines, "family\tFamily", "fixture")
        .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "family");
    assert_eq!(rows[0].cli_id, "family");
    assert!(rows[0].efforts.is_empty());
    assert_eq!(
        rows[0].raw_observations,
        [("family".into(), None, "family".into())]
    );
}

#[test]
fn r3_one_tab_row_control() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "family-low\tFamily (Low)",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "family (low)");
    assert_eq!(rows[0].cli_id, "family-low");
    assert!(rows[0].efforts.is_empty());
    assert_eq!(
        rows[0].raw_observations,
        [("family-low".into(), None, "family-low".into())]
    );
}

#[test]
fn r3_family_three_efforts() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "family-low\tFamily (Low)\nfamily-medium\tFamily (Medium)\nfamily-high\tFamily (High)",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "family");
    assert_eq!(rows[0].cli_id, "family");
    assert_eq!(rows[0].efforts, ["low", "medium", "high"]);
    assert_eq!(
        rows[0].raw_observations,
        [
            ("family".into(), Some("low".into()), "family-low".into()),
            (
                "family".into(),
                Some("medium".into()),
                "family-medium".into()
            ),
            ("family".into(), Some("high".into()), "family-high".into()),
        ]
    );
}

#[test]
fn r3_absent_family_terminal_suffix() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "orphan-high\tOrphan (High)",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "orphan (high)");
    assert_eq!(rows[0].cli_id, "orphan-high");
    assert!(rows[0].efforts.is_empty());
    assert_eq!(
        rows[0].raw_observations,
        [("orphan-high".into(), None, "orphan-high".into())]
    );
}

#[test]
fn r3_shared_name_exact_fixture() {
    assert_eq!(
        check_tab(
            "base-a-low\tShared (Low)\nbase-b-high\tShared (High)",
            &[
                (
                    "shared (low)",
                    "base-a-low",
                    &[],
                    &[("base-a-low", None, "base-a-low")]
                ),
                (
                    "shared (high)",
                    "base-b-high",
                    &[],
                    &[("base-b-high", None, "base-b-high")]
                )
            ]
        ),
        ()
    );
}

#[test]
fn r3_same_base_different_labels() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "family-low\tFamily (Low)\nfamily-high\tOther (High)",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "family");
    assert_eq!(rows[0].cli_id, "family");
    assert_eq!(rows[0].efforts, ["low", "high"]);
    assert_eq!(
        rows[0].raw_observations,
        [
            ("family".into(), Some("low".into()), "family-low".into()),
            ("family".into(), Some("high".into()), "family-high".into()),
        ]
    );
}

#[test]
fn r3_distinct_name_control() {
    assert_eq!(
        check_tab(
            "base-a-low\tShared (Low)\nbase-b-high\tOther (High)",
            &[
                (
                    "shared (low)",
                    "base-a-low",
                    &[],
                    &[("base-a-low", None, "base-a-low")]
                ),
                (
                    "other (high)",
                    "base-b-high",
                    &[],
                    &[("base-b-high", None, "base-b-high")]
                )
            ]
        ),
        ()
    );
}

#[test]
fn r3_identical_triple_once() {
    assert_eq!(
        check_tab(
            "family-low\tFamily (Low)\nfamily-low\tFamily (Low)",
            &[(
                "family (low)",
                "family-low",
                &[],
                &[("family-low", None, "family-low")]
            )]
        ),
        ()
    );
}

#[test]
fn r3_interleaved_observation_order() {
    assert_eq!(
        check_tab(
            "base-a-low\tShared (Low)\nbase-b-high\tShared (High)\nbase-a-high\tShared (High)",
            &[
                (
                    "shared",
                    "base-a",
                    &["low", "high"],
                    &[
                        ("base-a", Some("low"), "base-a-low"),
                        ("base-a", Some("high"), "base-a-high")
                    ]
                ),
                (
                    "shared (high)",
                    "base-b-high",
                    &[],
                    &[("base-b-high", None, "base-b-high")]
                ),
            ]
        ),
        ()
    );
}

#[test]
fn r3_mismatched_label_is_retained() {
    assert_eq!(
        check_tab(
            "family-low\tFamily (High)",
            &[(
                "family (high)",
                "family-low",
                &[],
                &[("family-low", None, "family-low")]
            )]
        ),
        ()
    );
}

#[test]
fn r3_interior_suffix_is_identity() {
    assert_eq!(
        check_tab(
            "family-low-v2\tFamily (Low)",
            &[(
                "family (low)",
                "family-low-v2",
                &[],
                &[("family-low-v2", None, "family-low-v2")]
            )]
        ),
        ()
    );
}

#[test]
fn r3_unknown_suffix_is_identity() {
    assert_eq!(
        check_tab(
            "family-turbo\tFamily (Low)",
            &[(
                "family (low)",
                "family-turbo",
                &[],
                &[("family-turbo", None, "family-turbo")]
            )]
        ),
        ()
    );
}

#[test]
fn r3_xhigh_suffix_splits_like_the_older_levels() {
    // The installed program added xhigh after the parser was written:
    // the newer level parses like low, medium and high.
    assert_eq!(
        check_tab(
            "family-low\tFamily (Low)\nfamily-xhigh\tFamily (XHigh)",
            &[(
                "family",
                "family",
                &["low", "xhigh"],
                &[
                    ("family", Some("low"), "family-low"),
                    ("family", Some("xhigh"), "family-xhigh")
                ]
            )],
        ),
        ()
    );
}

#[test]
fn r3_absent_family_unknown_control() {
    assert_eq!(
        check_tab(
            "orphan-ultra\tOrphan (High)",
            &[(
                "orphan (high)",
                "orphan-ultra",
                &[],
                &[("orphan-ultra", None, "orphan-ultra")]
            )]
        ),
        ()
    );
}

#[test]
fn r3_exact_base_case_is_preserved() {
    assert_eq!(
        check_tab(
            "Base-low\tFirst (Low)\nbase-high\tSecond (High)",
            &[
                (
                    "first (low)",
                    "Base-low",
                    &[],
                    &[("Base-low", None, "Base-low")]
                ),
                (
                    "second (high)",
                    "base-high",
                    &[],
                    &[("base-high", None, "base-high")]
                )
            ]
        ),
        ()
    );
}

#[test]
fn r3_canonical_key_keeps_first_spelling() {
    assert_eq!(
        check_tab(
            "base-a-low\tShared-Name (Low)\nbase-b-high\tshared name (High)",
            &[
                (
                    "shared-name (low)",
                    "base-a-low",
                    &[],
                    &[("base-a-low", None, "base-a-low")]
                ),
                (
                    "shared name (high)",
                    "base-b-high",
                    &[],
                    &[("base-b-high", None, "base-b-high")]
                )
            ]
        ),
        ()
    );
}

#[test]
fn r3_empty_listing_refused() {
    assert_eq!(
        check_failure(DiscoveryParser::TabEffortLines, "", "tab-effort-lines"),
        ()
    );
}
#[test]
fn r3_whitespace_listing_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::TabEffortLines,
            " \n\t ",
            "tab-effort-lines"
        ),
        ()
    );
}
#[test]
fn r3_blank_label_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::TabEffortLines,
            "family-low\t",
            "tab-effort-lines"
        ),
        ()
    );
}
#[test]
fn r3_invalid_base_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::TabEffortLines,
            "/family-low\tFamily (Low)",
            "tab-effort-lines"
        ),
        ()
    );
}

#[test]
fn r3_malformed_row_does_not_hide_valid() {
    assert_eq!(
        check_tab(
            "/bad-low\tBad (Low)\nfamily-low\tFamily (Low)",
            &[(
                "family (low)",
                "family-low",
                &[],
                &[("family-low", None, "family-low")]
            )]
        ),
        ()
    );
}
#[test]
fn r3_malformed_row_control() {
    assert_eq!(
        check_tab(
            "bad-low\tBad (Low)\nfamily-low\tFamily (Low)",
            &[
                ("bad (low)", "bad-low", &[], &[("bad-low", None, "bad-low")]),
                (
                    "family (low)",
                    "family-low",
                    &[],
                    &[("family-low", None, "family-low")]
                )
            ]
        ),
        ()
    );
}
#[test]
fn r3_bad_json_refused_without_echo() {
    assert_eq!(
        check_failure(
            DiscoveryParser::SlugJsonModels,
            "secret-output-text",
            "slug-json-models"
        ),
        ()
    );
}
#[test]
fn r3_slug_json_control() {
    let rows = parse_discovery(
        DiscoveryParser::SlugJsonModels,
        "{\"models\":[{\"slug\":\"family\",\"display_name\":\"Family\"}]}",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (&*rows[0].cli, &*rows[0].model, &*rows[0].cli_id),
        ("fixture", "family", "family")
    );
    assert!(rows[0].efforts.is_empty());
    assert_eq!(rows[0].free, None);
}
#[test]
fn r3_largest_numeric_entry_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::SlugJsonModels,
            "{\"models\":[18446744073709551615]}",
            "slug-json-models"
        ),
        ()
    );
}
#[test]
fn r3_changed_table_format_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::ModelTable,
            "provider model context max-out thinking images\np family 1M 64K yes",
            "pi-model-table"
        ),
        ()
    );
}
#[test]
fn r3_complete_table_control() {
    let rows = parse_discovery(
        DiscoveryParser::ModelTable,
        "provider model context max-out thinking images\np family 1M 64K yes yes",
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (&*rows[0].cli, &*rows[0].model, &*rows[0].cli_id),
        ("fixture", "p/family", "p/family")
    );
    assert!(rows[0].efforts.is_empty());
    assert_eq!(rows[0].free, None);
}
#[test]
fn r3_no_tab_listing_refused() {
    assert_eq!(
        check_failure(
            DiscoveryParser::TabEffortLines,
            "family-low Family (Low)",
            "tab-effort-lines"
        ),
        ()
    );
}

fn synthetic(extra: bool) {
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    for i in 0..93 {
        for (effort, label) in [("low", "Low"), ("medium", "Medium"), ("high", "High")] {
            let id = format!("family{i:03}-{effort}");
            lines.push(format!("{id}\tFamily{i:03} ({label})"));
            ids.push(id);
        }
    }
    if extra {
        lines.push("standalone\tStandalone".into());
        ids.push("standalone".into());
    }
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        &lines.join("\n"),
        "fixture",
    )
    .expect("valid fixture");
    assert_eq!(rows.len(), if extra { 94 } else { 93 });
    for (i, row) in rows.iter().take(93).enumerate() {
        let base = format!("family{i:03}");
        assert_eq!(row.model, base);
        assert_eq!(row.cli_id, base);
        assert_eq!(row.efforts, ["low", "medium", "high"]);
        let expected: Vec<_> = ["low", "medium", "high"]
            .iter()
            .map(|e| (base.clone(), Some((*e).to_string()), format!("{base}-{e}")))
            .collect();
        assert_eq!(row.raw_observations, expected);
    }
    if extra {
        let row = &rows[93];
        assert_eq!((&*row.model, &*row.cli_id), ("standalone", "standalone"));
        assert!(row.efforts.is_empty());
        assert_eq!(
            row.raw_observations,
            [("standalone".into(), None, "standalone".into())]
        );
    }
    assert_eq!(
        rows.iter()
            .flat_map(|row| row.raw_observations.iter().map(|(_, _, id)| id.clone()))
            .collect::<Vec<_>>(),
        ids
    );
}
#[test]
fn r3_synthetic_279_lossless() {
    assert_eq!(synthetic(false), ());
}
#[test]
fn r3_synthetic_280_no_cardinality_branch() {
    assert_eq!(synthetic(true), ());
}

#[test]
fn tab_non_ascii_label() {
    let rows = parse_discovery(DiscoveryParser::TabEffortLines, "family\tÉclair", "fixture")
        .expect("valid fixture");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].model, "éclair");
    assert_eq!(rows[0].cli_id, "family");
    assert!(rows[0].efforts.is_empty());
    assert_eq!(
        rows[0].raw_observations,
        [("family".into(), None, "family".into())]
    );
}

#[test]
fn r3_help_lists_only_known_levels() {
    assert_eq!(
        wefton_models::models_catalog::parse_effort_levels(
            "  --effort <E> (possible values: low, medium, high, ultra)"
        ),
        Some(vec!["low".into(), "medium".into(), "high".into()])
    );
}

#[test]
fn r3_help_without_levels_never_invents() {
    assert_eq!(
        wefton_models::models_catalog::parse_effort_levels("  --effort <E>"),
        None
    );
}

#[test]
fn effort_help_text_edge_cases() {
    use wefton_models::models_catalog::parse_effort_levels;

    for text in [
        "",
        " \n\t ",
        "0",
        "--effort (possible values: ultra)",
        "--effort (possible values: é)",
    ] {
        assert_eq!(parse_effort_levels(text), None);
    }
    assert_eq!(
        parse_effort_levels("--effort (possible values: high, low, high)"),
        Some(vec!["low".into(), "high".into()])
    );
}

#[test]
fn r3_discovery_never_guesses_tier() {
    let parsed = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "family-low\tFamily (Low)\nfamily-medium\tFamily (Medium)\nfamily-high\tFamily (High)",
        "fixture",
    )
    .expect("valid fixture");
    let rows = apply_diff(&[], &diff_catalog(&[], &parsed));
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.efforts, ["low", "medium", "high"]);
    assert!(row.tier_evidence.is_none());
    assert!(row.tier_override.is_none());
    assert!(row.tier_provenance.is_none());
    assert!(row.price_provenance.is_none());
    assert!(row.usage_provenance.is_none());
    assert!(row.research_state.is_none());
}

type ObservedRow = (
    String,
    String,
    Vec<String>,
    Vec<(String, Option<String>, String)>,
    Option<bool>,
);

fn check_non_tab(
    parser: DiscoveryParser,
    text: &str,
    expected: &[Expected<'_>],
    free: Option<bool>,
) -> Vec<ObservedRow> {
    let rows = parse_discovery(parser, text, "fixture").expect("valid fixture");
    assert_eq!(rows.len(), expected.len());
    for (row, (model, id, efforts, observations)) in rows.iter().zip(expected) {
        assert_eq!(row.cli, "fixture");
        assert_eq!(row.model.as_str(), *model);
        assert_eq!(row.cli_id.as_str(), *id);
        assert_eq!(row.free, free);
        assert_eq!(
            row.efforts.iter().map(String::as_str).collect::<Vec<_>>(),
            *efforts
        );
        assert_eq!(
            row.raw_observations
                .iter()
                .map(|(base, effort, raw)| (base.as_str(), effort.as_deref(), raw.as_str()))
                .collect::<Vec<_>>(),
            *observations
        );
    }
    rows.into_iter()
        .map(|row| {
            (
                row.model,
                row.cli_id,
                row.efforts,
                row.raw_observations,
                row.free,
            )
        })
        .collect()
}

#[test]
fn r3_interim_non_tab_no_effort() {
    let observed = check_non_tab(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"family-high","display_name":"Family (High)"}]}"#,
        &[(
            "family (high)",
            "family-high",
            &[],
            &[("family-high", None, "family-high")],
        )],
        None,
    );
    assert_eq!(
        observed,
        vec![(
            "family (high)".into(),
            "family-high".into(),
            vec![],
            vec![("family-high".into(), None, "family-high".into())],
            None
        )]
    );
}

#[test]
fn r3_interim_non_tab_listed_efforts() {
    let observed = check_non_tab(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"family-high","display_name":"Family (High)","supported_reasoning_levels":[{"effort":"none"},{"effort":"high"},{"effort":"low"},{"effort":"high"}]}]}"#,
        &[(
            "family (high)",
            "family-high",
            &["none", "high", "low"],
            &[
                ("family-high", Some("none"), "family-high"),
                ("family-high", Some("high"), "family-high"),
                ("family-high", Some("low"), "family-high"),
            ],
        )],
        None,
    );
    assert_eq!(
        observed,
        vec![(
            "family (high)".into(),
            "family-high".into(),
            vec!["none".into(), "high".into(), "low".into()],
            vec![
                (
                    "family-high".into(),
                    Some("none".into()),
                    "family-high".into()
                ),
                (
                    "family-high".into(),
                    Some("high".into()),
                    "family-high".into()
                ),
                (
                    "family-high".into(),
                    Some("low".into()),
                    "family-high".into()
                )
            ],
            None
        )]
    );
}

#[test]
fn r3_interim_non_tab_duplicate_merge() {
    let observed = check_non_tab(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"base-a-high","display_name":"Shared","supported_reasoning_levels":[{"effort":"high"}]},{"slug":"base-b-low","display_name":"Shared","supported_reasoning_levels":[{"effort":"low"},{"effort":"low"}]}]}"#,
        &[(
            "shared",
            "base-a-high",
            &["high", "low"],
            &[
                ("base-a-high", Some("high"), "base-a-high"),
                ("base-b-low", Some("low"), "base-b-low"),
            ],
        )],
        None,
    );
    assert_eq!(
        observed,
        vec![(
            "shared".into(),
            "base-a-high".into(),
            vec!["high".into(), "low".into()],
            vec![
                (
                    "base-a-high".into(),
                    Some("high".into()),
                    "base-a-high".into()
                ),
                ("base-b-low".into(), Some("low".into()), "base-b-low".into())
            ],
            None
        )]
    );
}

#[test]
fn r3_interim_non_tab_distinct_control() {
    let observed = check_non_tab(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"base-a-high","display_name":"Shared","supported_reasoning_levels":[{"effort":"high"}]},{"slug":"base-b-low","display_name":"Other","supported_reasoning_levels":[{"effort":"low"},{"effort":"low"}]}]}"#,
        &[
            (
                "shared",
                "base-a-high",
                &["high"],
                &[("base-a-high", Some("high"), "base-a-high")],
            ),
            (
                "other",
                "base-b-low",
                &["low"],
                &[("base-b-low", Some("low"), "base-b-low")],
            ),
        ],
        None,
    );
    assert_eq!(
        observed,
        vec![
            (
                "shared".into(),
                "base-a-high".into(),
                vec!["high".into()],
                vec![(
                    "base-a-high".into(),
                    Some("high".into()),
                    "base-a-high".into()
                )],
                None
            ),
            (
                "other".into(),
                "base-b-low".into(),
                vec!["low".into()],
                vec![("base-b-low".into(), Some("low".into()), "base-b-low".into())],
                None
            )
        ]
    );
}

#[test]
fn r3_interim_other_non_tab_parsers() {
    let provider = &[(
        "p/family-high",
        "p/family-high",
        &[][..],
        &[("p/family-high", None, "p/family-high")][..],
    )];
    for (parser, text, free) in [
        (DiscoveryParser::ProviderModelLines, "p/family-high", None),
        (
            DiscoveryParser::ModelTable,
            "provider model context max-out thinking images\np family-high 1M 64K yes yes",
            None,
        ),
        (
            DiscoveryParser::ProviderJsonDetails,
            "p/family-high\n{\"providerID\":\"p\",\"id\":\"family-high\",\"cost\":{\"input\":0,\"output\":0}}",
            Some(true),
        ),
    ] {
        let observed = check_non_tab(parser, text, provider, free);
        assert_eq!(
            observed,
            vec![(
                "p/family-high".into(),
                "p/family-high".into(),
                vec![],
                vec![("p/family-high".into(), None, "p/family-high".into())],
                free
            )]
        );
    }
    let observed = check_non_tab(
        DiscoveryParser::IdLabelLines,
        "Available models\nfamily-high - Family (High)",
        &[(
            "family (high)",
            "family-high",
            &[],
            &[("family-high", None, "family-high")],
        )],
        None,
    );
    assert_eq!(
        observed,
        vec![(
            "family (high)".into(),
            "family-high".into(),
            vec![],
            vec![("family-high".into(), None, "family-high".into())],
            None
        )]
    );
    let observed = check_non_tab(
        DiscoveryParser::BulletModelLines,
        "Available models\n* family-high",
        &[(
            "family-high",
            "family-high",
            &[],
            &[("family-high", None, "family-high")],
        )],
        None,
    );
    assert_eq!(
        observed,
        vec![(
            "family-high".into(),
            "family-high".into(),
            vec![],
            vec![("family-high".into(), None, "family-high".into())],
            None
        )]
    );
}
