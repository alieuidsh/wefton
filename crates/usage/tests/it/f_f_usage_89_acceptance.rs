//! ACCEPTANCE:

#[test]
fn f_f_usage_89_reminder_kinds_match_accessors() {
    let kinds = wefton_usage::pacing_compose::reminder_kinds();
    assert_eq!(
        kinds
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["fast", "slow", "unused"]
    );
    let by_kind = |kind: &str| {
        kinds
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap_or_else(|| panic!("missing kind {kind}"))
    };
    assert!(
        by_kind("fast").thresholds.is_empty(),
        "fast has no tunable threshold entries"
    );
    assert_eq!(
        by_kind("slow").thresholds,
        std::collections::BTreeMap::from([
            (
                "near_reset_hours".to_string(),
                wefton_usage_rules::pacing_slow::near_reset_hours() as f64,
            ),
            (
                "slow_min_remaining_percent".to_string(),
                wefton_usage_rules::pacing_slow::slow_min_remaining_percent(),
            ),
            (
                "presentation_lead_minutes".to_string(),
                wefton_usage_rules::pacing_keys::presentation_lead_minutes() as f64,
            ),
        ])
    );
    assert_eq!(
        by_kind("slow").thresholds,
        std::collections::BTreeMap::from([
            ("near_reset_hours".to_string(), 5.0),
            ("slow_min_remaining_percent".to_string(), 50.0),
            ("presentation_lead_minutes".to_string(), 60.0),
        ])
    );
    assert_eq!(
        by_kind("unused").thresholds,
        std::collections::BTreeMap::from([
            (
                "near_reset_hours".to_string(),
                wefton_usage_rules::pacing_slow::near_reset_hours() as f64,
            ),
            (
                "unused_age_hours".to_string(),
                wefton_usage_rules::unused::unused_age_hours() as f64,
            ),
            (
                "presentation_lead_minutes".to_string(),
                wefton_usage_rules::pacing_keys::presentation_lead_minutes() as f64,
            ),
        ])
    );
    assert_eq!(
        by_kind("unused").thresholds,
        std::collections::BTreeMap::from([
            ("near_reset_hours".to_string(), 5.0),
            ("unused_age_hours".to_string(), 8.0),
            ("presentation_lead_minutes".to_string(), 60.0),
        ])
    );
}
