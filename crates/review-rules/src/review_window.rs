#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDimension {
    Design,
    Functionality,
    Complexity,
    Tests,
    Naming,
    Comments,
    Style,
    Documentation,
    Security,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DimensionRating {
    Clear,
    Nit,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewForm {
    Legacy,
    Structured,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    Accepted,
    FormInconsistent,
    DelayFinding,
    Unverified,
}

pub fn apply(
    _input: crate::review_window::ReviewEvent,
    _now: std::time::SystemTime,
) -> Result<crate::review_window::ReviewOutcome, wefton_foundation::core_error::WeftonError> {
    Err(refusal(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "review event evaluation is unsupported until ReviewEvent carries assignment and request evidence",
        None,
    ))
}

pub fn validate_structured_form(
    dimensions: &[(
        crate::review_window::ReviewDimension,
        crate::review_window::DimensionRating,
    )],
    verdict: crate::review_directives::Verdict,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut seen = [false; REQUIRED_DIMENSIONS];
    let mut blocking = false;
    for (dimension, rating) in dimensions {
        seen[dimension_slot(dimension)] = true;
        blocking |= matches!(rating, DimensionRating::Blocking);
    }
    if seen.iter().any(|present| !present) {
        return Err(refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "the structured review form requires all nine dimensions",
            None,
        ));
    }
    let consistent = match verdict {
        crate::review_directives::Verdict::Pass => !blocking,
        crate::review_directives::Verdict::Fail => blocking,
    };
    if consistent {
        Ok(())
    } else {
        Err(refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "the structured verdict contradicts the dimension ratings",
            Some("review_form_inconsistent"),
        ))
    }
}

pub fn first_response_hours() -> u64 {
    24
}

pub fn final_verdict_hours() -> u64 {
    48
}

const REQUIRED_DIMENSIONS: usize = 9;

fn dimension_slot(dimension: &ReviewDimension) -> usize {
    match dimension {
        ReviewDimension::Design => 0,
        ReviewDimension::Functionality => 1,
        ReviewDimension::Complexity => 2,
        ReviewDimension::Tests => 3,
        ReviewDimension::Naming => 4,
        ReviewDimension::Comments => 5,
        ReviewDimension::Style => 6,
        ReviewDimension::Documentation => 7,
        ReviewDimension::Security => 8,
    }
}

fn refusal(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: Option<&str>,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    if let Some(reason) = reason {
        details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        );
    }
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}
