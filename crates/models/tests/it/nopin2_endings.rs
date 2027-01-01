//! The end of a name is a level only when the vendor's list says
//! so for that very model. `x-pro` and its siblings are models.

use wefton_models::models_catalog::{
    DiscoveryParser, listed_efforts, parse_discovery, parse_discovery_levels,
};

#[test]
fn suffix_names_stay_models_when_the_list_does_not_call_them_levels() {
    let text = "x-pro\tX (Pro)\nx-mini\tX (Mini)\nx-flash\tX (Flash)\nx-max\tX (Max)\n";
    let levels = listed_efforts("--effort (possible values: low, medium, high, xhigh, max)")
        .expect("vendor levels");
    let rows = parse_discovery_levels(DiscoveryParser::TabEffortLines, text, "agy", Some(&levels))
        .expect("parses");
    let ids: Vec<_> = rows.iter().map(|row| row.cli_id.as_str()).collect();
    assert_eq!(ids, ["x-pro", "x-mini", "x-flash", "x-max"]);
    assert!(
        rows.iter().all(|row| row.efforts.is_empty()),
        "{:?}",
        rows.iter().map(|row| &row.cli_id).collect::<Vec<_>>()
    );
}

#[test]
fn grok_level_in_the_name_stays_the_model() {
    // Grok's list names the level inside the model id. The label does
    // not carry a `(Level)` ending, so the name stays the model.
    let levels =
        listed_efforts("--effort (possible values: low, medium, high)").expect("vendor levels");
    let rows = parse_discovery_levels(
        DiscoveryParser::TabEffortLines,
        "grok-4.7-medium\tGrok 4.7 Medium\ngrok-4.7\tGrok 4.7\ncomposer-2.5\tComposer 2.5\n",
        "grok",
        Some(&levels),
    )
    .expect("parses");
    let ids: Vec<_> = rows.iter().map(|row| row.cli_id.as_str()).collect();
    assert!(ids.contains(&"grok-4.7-medium"), "{ids:?}");
    assert!(ids.contains(&"grok-4.7"), "{ids:?}");
    assert!(ids.contains(&"composer-2.5"), "{ids:?}");
    assert!(
        rows.iter().all(|row| row.efforts.is_empty()),
        "{:?}",
        rows.iter().map(|row| &row.cli_id).collect::<Vec<_>>()
    );
}

#[test]
fn agy_max_folds_like_the_vendor_program_folds_it() {
    // Real `agy --help` names low|medium|high|xhigh while `agy models`
    // lists `-high` and `-max` variants: the vendor's own program
    // folds `-max` like its siblings, and every other live name is
    // kept or folded as that program does.
    let levels = listed_efforts("--effort <low|medium|high|xhigh>  Reasoning effort")
        .expect("vendor levels");
    assert_eq!(levels, ["low", "medium", "high", "xhigh"]);
    let text = "gemini-4-neon-high\tGemini Neon (High)\n\
        gemini-4-neon-max\tGemini Neon (Max)\n\
        gemini-4-pulse-low\tGemini Pulse (Low)\n\
        gemini-4-pulse-medium\tGemini Pulse (Medium)\n\
        gemini-4-pulse-high\tGemini Pulse (High)\n\
        gemini-4-pulse-xhigh\tGemini Pulse (XHigh)\n\
        gemini-2-rover\tGemini Rover\n";
    let rows = parse_discovery_levels(DiscoveryParser::TabEffortLines, text, "agy", Some(&levels))
        .expect("parses");
    assert_eq!(rows.len(), 3);
    let neon = rows
        .iter()
        .find(|row| row.cli_id == "gemini-4-neon")
        .expect("neon folds");
    assert_eq!(neon.model, "gemini neon");
    assert_eq!(neon.efforts, ["high", "max"]);
    let pulse = rows
        .iter()
        .find(|row| row.cli_id == "gemini-4-pulse")
        .expect("pulse folds");
    assert_eq!(pulse.efforts, ["low", "medium", "high", "xhigh"]);
    let rover = rows
        .iter()
        .find(|row| row.cli_id == "gemini-2-rover")
        .expect("rover stays");
    assert!(rover.efforts.is_empty());
}

#[test]
fn agy_recorded_listing_keeps_or_folds_every_live_name() {
    // The closest recorded `agy models` list (the catseed stand-in)
    // plus the live `-max` variant the real program lists: with the
    // real `--help` (no `max`, no `none`), every live name is kept or
    // folded as the vendor's own program does.
    let levels = listed_efforts("--effort <low|medium|high|xhigh>  Reasoning effort")
        .expect("vendor levels");
    let text = "Fetching available models...\n\
        gemini-4-neon-high\tGemini Neon (High)\n\
        gemini-4-neon-xhigh\tGemini Neon (XHigh)\n\
        gemini-4-neon-medium\tGemini Neon (Medium)\n\
        gemini-4-neon-low\tGemini Neon (Low)\n\
        gemini-4-neon-max\tGemini Neon (Max)\n\
        gemini-4-carbon-medium\tGemini Carbon (Medium)\n\
        gemini-4-carbon-high\tGemini Carbon (High)\n\
        gemini-4-carbon-low\tGemini Carbon (Low)\n\
        gemini-helium-high\tGemini Helium (High)\n\
        gemini-helium-xhigh\tGemini Helium (XHigh)\n\
        gemini-helium-medium\tGemini Helium (Medium)\n\
        gemini-helium-low\tGemini Helium (Low)\n\
        gemini-4-hydrogen-high\tGemini Hydrogen (High)\n\
        gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)\n\
        gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)\n\
        gemini-4-hydrogen-low\tGemini Hydrogen (Low)\n\
        gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
        claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
        claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
        claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
        claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)\n\
        claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n\
        claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)\n";
    let rows = parse_discovery_levels(DiscoveryParser::TabEffortLines, text, "agy", Some(&levels))
        .expect("parses");
    let folded = |id: &str| rows.iter().find(|row| row.cli_id == id).expect(id);
    assert_eq!(
        folded("gemini-4-neon").efforts,
        ["high", "xhigh", "medium", "low", "max"]
    );
    assert_eq!(folded("gemini-4-carbon").efforts, ["medium", "high", "low"]);
    assert_eq!(
        folded("gemini-helium").efforts,
        ["high", "xhigh", "medium", "low"]
    );
    assert_eq!(
        folded("gemini-4-hydrogen").efforts,
        ["high", "xhigh", "medium", "low"]
    );
    assert_eq!(folded("claude-opus-5-5").efforts, ["low", "medium", "high"]);
    assert_eq!(
        folded("claude-sonnet-5-5").efforts,
        ["low", "medium", "high"]
    );
    for id in ["gemini-pro-orchestrator-neon", "gemini-pro-orchestrator"] {
        let kept = folded(id);
        assert!(kept.efforts.is_empty(), "{id} stays a model");
    }
    assert_eq!(rows.len(), 8);
}

#[test]
fn non_matching_label_row_stays_unfolded_beside_folded_siblings() {
    // `foo-low` paired with `Foo (Thinking)` is not a level of `foo`,
    // even while its matching siblings fold.
    let levels = listed_efforts("--effort <low|medium|high|xhigh>  Reasoning effort")
        .expect("vendor levels");
    let text = "foo-low\tFoo (Low)\nfoo-high\tFoo (High)\nfoo-low\tFoo (Thinking)\nfoo-high\tFoo (Thinking)\n";
    let rows = parse_discovery_levels(DiscoveryParser::TabEffortLines, text, "agy", Some(&levels))
        .expect("parses");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].model, "foo");
    assert_eq!(rows[0].cli_id, "foo");
    assert_eq!(rows[0].efforts, ["low", "high"]);
    assert_eq!(rows[1].model, "foo (thinking)");
    assert_eq!(rows[1].cli_id, "foo-low");
    assert!(rows[1].efforts.is_empty());
    assert_eq!(rows[2].model, "foo (thinking)");
    assert_eq!(rows[2].cli_id, "foo-high");
    assert!(rows[2].efforts.is_empty());
}

#[test]
fn grok_bullet_listing_keeps_every_live_name() {
    // `xai.grok` discovers via bullet-model-lines. The recorded ACP
    // fixtures offer grok-4.7, grok-4.6, composer-2.5 and grok-4.5,
    // and grok-4.7 also answers as grok-4.7-medium: every live name
    // stays a model.
    let text = "Available models:\n* grok-4.7\n* grok-4.6\n* composer-2.5\n* grok-4.5\n* grok-4.7-medium\n";
    let rows = parse_discovery(DiscoveryParser::BulletModelLines, text, "grok").expect("parses");
    let ids: Vec<_> = rows.iter().map(|row| row.cli_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "grok-4.7",
            "grok-4.6",
            "composer-2.5",
            "grok-4.5",
            "grok-4.7-medium"
        ]
    );
    assert!(rows.iter().all(|row| row.efforts.is_empty()));
}

#[test]
fn missing_effort_vocabulary_keeps_model_names_intact() {
    let text = "x-high\tX (High)\nx-max\tX (Max)\n";
    let rows = parse_discovery_levels(DiscoveryParser::TabEffortLines, text, "agy", Some(&[]))
        .expect("parses");
    let ids: Vec<_> = rows.iter().map(|row| row.cli_id.as_str()).collect();
    assert_eq!(ids, ["x-high", "x-max"]);
    assert!(rows.iter().all(|row| row.efforts.is_empty()));
}

#[test]
fn hyphenated_levels_keep_the_whole_vendor_spelling() {
    for help in [
        "--effort (possible values: low, extra-high)",
        "--effort <low|extra-high>",
    ] {
        let levels = listed_efforts(help).unwrap();
        assert_eq!(levels, ["low", "extra-high"]);
        let rows = parse_discovery_levels(
            DiscoveryParser::TabEffortLines,
            "x-v2-low\tX (Low)\nx-v2-extra-high\tX ( Extra-High )\nx-v2-extra-high\tOther (High)\n",
            "agy",
            Some(&levels),
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cli_id, "x-v2");
        assert_eq!(rows[0].efforts, ["low", "extra-high"]);
        assert_eq!(rows[1].cli_id, "x-v2-extra-high");
        assert!(rows[1].efforts.is_empty());
    }
}

#[test]
fn community_listing_alone_cannot_make_model_names_into_levels() {
    let rows = parse_discovery(
        DiscoveryParser::TabEffortLines,
        "x-pro\tX (Pro)\nx-mini\tX (Mini)\n",
        "unverified.demo",
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].cli_id, "x-pro");
    assert_eq!(rows[1].cli_id, "x-mini");
}
