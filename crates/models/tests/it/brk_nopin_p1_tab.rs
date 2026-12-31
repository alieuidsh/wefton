//! The tab-list parser folds effort variants
//! into their base only for four levels (low/medium/high/xhigh). A
//! level a newer program version adds in variant form (`base-max` +
//! `Label (Max)`, the exact shape the shipped xhigh fixture uses)
//! becomes a phantom row with a polluted name instead of a level of
//! its base — so `set-model --effort max` is refused although the
//! program offers max, the same failure xhigh had before this change.

use wefton_models::models_catalog::{DiscoveryParser, parse_discovery};

#[test]
fn brk_newer_max_variant_folds_into_its_base() {
    let text = "gemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-max\tGemini Neon (Max)\n";
    let rows = parse_discovery(DiscoveryParser::TabEffortLines, text, "agy").expect("parses");
    assert_eq!(rows.len(), 1, "one base row, no phantom row");
    assert_eq!(rows[0].model, "gemini neon");
    assert_eq!(rows[0].cli_id, "gemini-4-neon");
    assert!(
        rows[0].efforts.iter().any(|level| level == "max"),
        "base row keeps max: {:?}",
        rows[0].efforts
    );
}

#[test]
fn brk_newer_ultra_variant_folds_into_its_base() {
    let text = "gemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-ultra\tGemini Neon (Ultra)\n";
    let rows = parse_discovery(DiscoveryParser::TabEffortLines, text, "agy").expect("parses");
    assert_eq!(rows.len(), 1, "one base row, no phantom row");
    assert!(
        rows[0].efforts.iter().any(|level| level == "ultra"),
        "base row keeps ultra: {:?}",
        rows[0].efforts
    );
}
