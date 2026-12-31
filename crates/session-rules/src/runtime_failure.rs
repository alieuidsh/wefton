use std::time::SystemTime;
use wefton_contracts::vendor_fault::{
    QuotaWindowSample, VendorFault, quota_limits, window_binds_model,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

pub use wefton_contracts::turn_contract::FailureClass;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureClassification {
    pub category: crate::runtime_failure::FailureClass,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackoffSettings {
    pub base_ms: u64,
    pub max_ms: u64,
    pub max_attempts: u64,
}

const SPECIAL: &[char] = &[
    '\\', '^', '$', '.', '|', '?', '*', '+', '(', ')', '[', ']', '{', '}',
];

/// The ordinary cap, in milliseconds, for a quota hold whose end is not
/// known: no exhausted binding window names a reset. The hold ends at the next live reading or after this cap,
/// never without an end.
pub const QUOTA_HOLD_END_CAP_MS: u64 = 5 * 60 * 1000;

pub fn default_backoff() -> crate::runtime_failure::BackoffSettings {
    BackoffSettings {
        base_ms: 2000,
        max_ms: 60000,
        max_attempts: 3,
    }
}

/// The transport verdict presented to a caller. The public inferred flag
/// remains false because unrecognized diagnostics carry no class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultVerdict {
    pub class: FailureClass,
    pub inferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFailure {
    pub class: FailureClass,
    pub inferred: bool,
    pub reset_after_ms: Option<u64>,
    pub retry_after_ms: Option<u64>,
}

/// Only the transport assigns a class, at the vendor protocol boundary.
pub fn classify_fault(fault: &VendorFault) -> FaultVerdict {
    FaultVerdict {
        class: fault.class.unwrap_or(FailureClass::Unknown),
        inferred: false,
    }
}

/// The wait shown for a single seat. Never use this summary to date a
/// stored hold: each exhausted limit has its own deadline.
pub fn quota_hold_end(
    windows: &[QuotaWindowSample],
    model: Option<&str>,
    now: SystemTime,
) -> Option<SystemTime> {
    let limits = quota_limits(windows, now, false, |w| window_binds_model(w, model));
    limits.iter().filter_map(|limit| limit.resets_at).max()
}

/// The transport class, the outstanding quota reset or ordinary cap,
/// and the retry-after reported by the protocol.
pub fn turn_failure(
    fault: &VendorFault,
    windows: &[QuotaWindowSample],
    model: Option<&str>,
    retry_after_ms: Option<u64>,
    now: SystemTime,
) -> TurnFailure {
    let verdict = classify_fault(fault);
    let reset_after_ms = (verdict.class == FailureClass::QuotaExhausted).then(|| {
        quota_limits(windows, now, true, |w| window_binds_model(w, model))
            .iter()
            .map(|limit| {
                limit
                    .resets_at
                    .and_then(|at| at.duration_since(now).ok())
                    .and_then(|wait| u64::try_from(wait.as_millis()).ok())
                    .unwrap_or(QUOTA_HOLD_END_CAP_MS)
            })
            .max()
            .unwrap_or(QUOTA_HOLD_END_CAP_MS)
    });
    TurnFailure {
        class: verdict.class,
        inferred: verdict.inferred,
        reset_after_ms,
        retry_after_ms,
    }
}

pub fn backoff_delay_ms(
    attempt: u64,
    settings: &crate::runtime_failure::BackoffSettings,
    retry_after_ms: Option<u64>,
    random: f64,
) -> u64 {
    if let Some(after) = retry_after_ms {
        return after.min(settings.max_ms);
    }
    let step = if settings.base_ms == 0 {
        0.0
    } else {
        (settings.base_ms as f64 * 2f64.powf(attempt as f64 - 1.0)).min(settings.max_ms as f64)
    };
    ((step / 2.0) + (step / 2.0) * random).round() as u64
}

pub fn format_duration(ms: u64) -> String {
    let mut rest = ms.div_ceil(1000);
    let mut parts: Vec<String> = Vec::new();
    for (unit_secs, suffix) in [(86_400u64, 'd'), (3_600, 'h'), (60, 'm'), (1, 's')] {
        let value = rest / unit_secs;
        rest %= unit_secs;
        if value > 0 {
            parts.push(format!("{value}{suffix}"));
        }
    }
    if parts.is_empty() {
        "0s".to_string()
    } else {
        parts.join(" ")
    }
}

pub fn failure_pattern_problems(patterns: &[String]) -> Vec<String> {
    if patterns.len() > MAX_PATTERNS {
        return vec![format!(
            "spec.failure_patterns must be an array of at most {MAX_PATTERNS} patterns"
        )];
    }
    patterns
        .iter()
        .enumerate()
        .filter_map(|(index, pattern)| {
            if pattern.chars().count() > MAX_PATTERN_LENGTH {
                Some(format!("spec.failure_patterns[{index}] must be a string of at most {MAX_PATTERN_LENGTH} characters"))
            } else if !pattern_is_valid(pattern) {
                Some(format!("spec.failure_patterns[{index}] must be a valid regular expression"))
            } else {
                None
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledFailurePattern;

pub fn compile_failure_patterns(
    patterns: &[String],
) -> Result<
    Vec<crate::runtime_failure::CompiledFailurePattern>,
    wefton_foundation::core_error::WeftonError,
> {
    if let Some(index) = patterns.iter().position(|p| !pattern_is_valid(p)) {
        return Err(invalid_pattern(index));
    }
    Ok(patterns.iter().map(|_| CompiledFailurePattern).collect())
}

pub fn failure_reported_by(
    output: &str,
    patterns: &[String],
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    compile_failure_patterns(patterns)?;
    if output.is_empty() {
        return Ok(false);
    }
    Ok(patterns
        .iter()
        .any(|p| !p.chars().any(|c| SPECIAL.contains(&c)) && output.contains(p.as_str())))
}

pub fn max_failure_patterns() -> usize {
    MAX_PATTERNS
}

pub fn max_failure_pattern_length() -> usize {
    MAX_PATTERN_LENGTH
}

const MAX_PATTERNS: usize = 16;
const MAX_PATTERN_LENGTH: usize = 200;

fn invalid_pattern(index: usize) -> WeftonError {
    let message = format!("spec.failure_patterns[{index}] must be a valid regular expression");
    wefton_error(
        ErrorCode::InvalidInput,
        &message,
        &std::collections::BTreeMap::new(),
        &held_value_registry(),
    )
}

fn pattern_is_valid(pattern: &str) -> bool {
    let (mut parens, mut brackets, mut escaped) = (0i64, 0i64, false);
    for c in pattern.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '(' => parens += 1,
            ')' => parens -= 1,
            '[' => brackets += 1,
            ']' => brackets -= 1,
            _ => {}
        }
        if parens < 0 || brackets < 0 {
            return false;
        }
    }
    !escaped && parens == 0 && brackets == 0
}
