use std::time::{Duration, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;
use wefton_review_rules::review_window::{
    DimensionRating, ReviewDimension, ReviewEvent, ReviewOutcome, apply, final_verdict_hours,
    first_response_hours, validate_structured_form,
};

fn dimension_of(index: usize) -> ReviewDimension {
    match index {
        0 => ReviewDimension::Design,
        1 => ReviewDimension::Functionality,
        2 => ReviewDimension::Complexity,
        3 => ReviewDimension::Tests,
        4 => ReviewDimension::Naming,
        5 => ReviewDimension::Comments,
        6 => ReviewDimension::Style,
        7 => ReviewDimension::Documentation,
        _ => ReviewDimension::Security,
    }
}

fn nine(
    rate: impl Fn(&ReviewDimension) -> DimensionRating,
) -> Vec<(ReviewDimension, DimensionRating)> {
    (0..9)
        .map(|index| {
            let rating = rate(&dimension_of(index));
            (dimension_of(index), rating)
        })
        .collect()
}

fn all_clear() -> Vec<(ReviewDimension, DimensionRating)> {
    nine(|_| DimensionRating::Clear)
}

fn rated(
    target: fn(&ReviewDimension) -> bool,
    rating: fn() -> DimensionRating,
) -> Vec<(ReviewDimension, DimensionRating)> {
    nine(|d| {
        if target(d) {
            rating()
        } else {
            DimensionRating::Clear
        }
    })
}

fn is_design(d: &ReviewDimension) -> bool {
    matches!(d, ReviewDimension::Design)
}

fn is_security(d: &ReviewDimension) -> bool {
    matches!(d, ReviewDimension::Security)
}

fn is_style(d: &ReviewDimension) -> bool {
    matches!(d, ReviewDimension::Style)
}

fn is_tests_or_naming(d: &ReviewDimension) -> bool {
    matches!(d, ReviewDimension::Tests | ReviewDimension::Naming)
}

fn blocking() -> DimensionRating {
    DimensionRating::Blocking
}

fn nit() -> DimensionRating {
    DimensionRating::Nit
}

fn form_error(result: Result<(), WeftonError>) -> WeftonError {
    match result {
        Err(error) => error,
        Ok(()) => panic!("expected an error, got Ok"),
    }
}

fn event_error(result: Result<ReviewOutcome, WeftonError>) -> WeftonError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("expected an error, got an outcome"),
    }
}

fn inconsistent_reason() -> Option<JsonValue> {
    Some(JsonValue::String("review_form_inconsistent".to_string()))
}

#[test]
fn p3_first_response_hours_is_24() {
    assert_eq!(first_response_hours(), 24);
}

#[test]
fn p3_final_verdict_hours_is_48() {
    assert_eq!(final_verdict_hours(), 48);
}

#[test]
fn p3_structured_all_clear_pass_ok() {
    assert!(matches!(
        validate_structured_form(&all_clear(), Verdict::Pass),
        Ok(())
    ));
}

#[test]
fn p3_structured_nit_only_pass_ok() {
    let form = rated(is_tests_or_naming, nit);
    assert!(matches!(
        validate_structured_form(&form, Verdict::Pass),
        Ok(())
    ));
}

#[test]
fn p3_structured_pass_with_blocking_rejected() {
    let form = rated(is_security, blocking);
    let error = form_error(validate_structured_form(&form, Verdict::Pass));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details.get("reason").cloned(), inconsistent_reason());
}

#[test]
fn p3_structured_fail_with_blocking_ok() {
    let form = rated(is_design, blocking);
    assert!(matches!(
        validate_structured_form(&form, Verdict::Fail),
        Ok(())
    ));
}

#[test]
fn p3_structured_fail_with_style_blocking_ok() {
    let form = rated(is_style, blocking);
    assert!(matches!(
        validate_structured_form(&form, Verdict::Fail),
        Ok(())
    ));
}

#[test]
fn t02_structured_fail_without_blocking_rejected() {
    let form = rated(is_style, nit);
    let error = form_error(validate_structured_form(&form, Verdict::Fail));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details.get("reason").cloned(), inconsistent_reason());
}

#[test]
fn p3_structured_missing_dimension_rejected() {
    let mut form = all_clear();
    form.retain(|(d, _)| !is_security(d));
    assert_eq!(form.len(), 8);
    let error = form_error(validate_structured_form(&form, Verdict::Pass));
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn p3_apply_unsupported_until_review_event_erratum() {
    let now = UNIX_EPOCH + Duration::from_secs(86_400);
    let error = event_error(apply(ReviewEvent, now));
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn p3_structured_empty_dimensions_rejected() {
    let error = form_error(validate_structured_form(&[], Verdict::Pass));
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn p3_structured_duplicate_clear_dimension_pass_ok() {
    let mut form = all_clear();
    form.push((ReviewDimension::Design, DimensionRating::Clear));
    assert_eq!(form.len(), 10);
    assert!(matches!(
        validate_structured_form(&form, Verdict::Pass),
        Ok(())
    ));
}

#[test]
fn p3_structured_duplicate_dimension_with_blocking_counts_as_blocking() {
    let mut form = all_clear();
    form.push((ReviewDimension::Design, DimensionRating::Blocking));
    let error = form_error(validate_structured_form(&form, Verdict::Pass));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details.get("reason").cloned(), inconsistent_reason());
    assert!(matches!(
        validate_structured_form(&form, Verdict::Fail),
        Ok(())
    ));
}

#[test]
fn p3_structured_missing_dimension_rejected_for_fail_too() {
    let mut form = rated(is_design, blocking);
    form.retain(|(d, _)| !is_security(d));
    let error = form_error(validate_structured_form(&form, Verdict::Fail));
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn p3_apply_zero_time_unsupported() {
    let error = event_error(apply(ReviewEvent, UNIX_EPOCH));
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn p3_apply_pre_epoch_time_unsupported() {
    let error = event_error(apply(ReviewEvent, UNIX_EPOCH - Duration::from_secs(1)));
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn p3_apply_after_48_hours_still_unsupported() {
    let error = event_error(apply(
        ReviewEvent,
        UNIX_EPOCH + Duration::from_secs(49 * 3_600),
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
}
