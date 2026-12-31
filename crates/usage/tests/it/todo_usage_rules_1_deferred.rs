//! ACCEPTANCE:
use std::time::UNIX_EPOCH;
use wefton_contracts::usage_check_records::Language;
use wefton_feature_ports::batch_check::{
    BatchCheck, BatchCompleteness, BatchEligibility, BatchVerdict, EligibilityResult, MoneyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_usage_rules::present::{DisplayZone, ZoneSource};

#[test]
fn usage_batch_preview_not_in_first_release() {
    let input = BatchCheck {
        version: 1,
        check_id: "check".into(),
        evaluation_id: "eval".into(),
        evaluated_at: UNIX_EPOCH,
        project_id: "project".into(),
        plan_id: "plan".into(),
        plan_revision: 1,
        plan_hash: "hash".into(),
        policy_revision: 1,
        registry_revision: "registry".into(),
        input_refs: vec![],
        eligibility: BatchEligibility {
            evaluation_id: "eval".into(),
            observed_at: None,
            result: EligibilityResult::Unknown,
            reason: None,
        },
        verdict: BatchVerdict::Unknown,
        completeness: BatchCompleteness::Partial,
        windows: vec![],
        limiting_qs: vec![],
        money: MoneyResult {
            per_choice: vec![],
            by_currency: vec![],
            subscription_metadata: vec![],
            reason: None,
        },
        assumptions: vec![],
        actions: vec![],
        valid_until: None,
    };
    let zone = DisplayZone {
        name: "UTC".into(),
        source: ZoneSource::UtcFallback,
        offset_minutes: Some(0),
    };
    let error = wefton_usage::batch_present::render_batch(&input, Language::En, &zone).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_preview_not_in_first_release".into()
        ))
    );
}
