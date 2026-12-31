//! ACCEPTANCE: review-copy part.

#[test]
fn community_runtime_covers_instruction_rules() {
    // Community runtimes protect the union of all known instruction
    // files, so they always count as covered.
    assert!(wefton_review::review_copy::instructions::covers_runtime(
        "unverified.demo"
    ));
    // Existing verified runtimes keep their current coverage.
    assert!(wefton_review::review_copy::instructions::covers_runtime(
        "openai.codex"
    ));
    assert!(wefton_review::review_copy::instructions::covers_runtime(
        "github.copilot"
    ));
}

#[test]
fn manifest_declared_file_protected() {
    use wefton_review::review_copy::instructions::protects_manifest_file;
    let files = vec!["EXAMPLE.md".to_string(), "docs/RULES.md".to_string()];
    assert!(protects_manifest_file("EXAMPLE.md", &files));
    assert!(protects_manifest_file("work/EXAMPLE.md", &files));
    assert!(protects_manifest_file("docs/RULES.md", &files));
    assert!(!protects_manifest_file("src/main.rs", &files));
}

#[test]
fn required_review_uses_stored_verdict_and_tier() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_review::review_assign::pass_counts_toward_gate;
    let fields = |tier: &str, advisory: bool| {
        let mut m = std::collections::BTreeMap::new();
        m.insert("verdict".to_string(), JsonValue::String("PASS".into()));
        m.insert("reviewer_tier".to_string(), JsonValue::String(tier.into()));
        m.insert("advisory".to_string(), JsonValue::Bool(advisory));
        JsonValue::Object(m)
    };
    assert!(pass_counts_toward_gate(&fields("verified", false)));
    assert!(!pass_counts_toward_gate(&fields("community", false)));
    assert!(!pass_counts_toward_gate(&fields("verified", true)));
    assert!(pass_counts_toward_gate(&fields("legacy", false)));
    assert!(!pass_counts_toward_gate(&fields("unknown", false)));
    assert!(pass_counts_toward_gate(&JsonValue::Object(
        [("verdict".into(), JsonValue::String("PASS".into()))].into()
    )));
    assert!(!pass_counts_toward_gate(&JsonValue::Object(
        Default::default()
    )));
}

#[test]
fn community_tier_alone_cannot_satisfy_review() {
    let row = wefton_review::review_assign::pass_counts_toward_gate(
        &wefton_foundation::core_error::JsonValue::Object(
            [(
                "reviewer_tier".to_string(),
                wefton_foundation::core_error::JsonValue::String("community".into()),
            )]
            .into_iter()
            .collect(),
        ),
    );
    assert!(!row);
}
