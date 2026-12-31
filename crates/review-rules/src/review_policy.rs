#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffortWarning {
    Equal,
    Lower,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReworkPath {
    Quality5,
    RetainedConfigured,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiversityMode {
    Off,
    Runtime,
    Model,
    Auto,
    AutoModel,
    AutoRuntime,
    AutoNone,
    AutoUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortChoice {
    pub effort: Option<String>,
    pub levels: Option<Vec<String>>,
    pub supported: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingShapeWarning {
    FindingSeverityMissing { count: usize },
    NotCheckedMissing,
}

pub fn check_diversity(
    author: &wefton_foundation::core_error::JsonValue,
    reviewer: &wefton_foundation::core_error::JsonValue,
    effective_mode: crate::review_policy::DiversityMode,
    human_override: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if human_override || diverse(author, reviewer, &effective_mode) {
        return Ok(());
    }
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("review_diversity_unmet".to_string()),
    );
    Err(wefton_error(
        ErrorCode::Forbidden,
        "review diversity requirement is unmet",
        &details,
        &held_value_registry(),
    ))
}

pub fn effort_warning(
    author: Option<&crate::review_policy::EffortChoice>,
    reviewer: Option<&crate::review_policy::EffortChoice>,
) -> Option<crate::review_policy::EffortWarning> {
    let unsupported =
        |choice: Option<&EffortChoice>| choice.is_some_and(|c| c.supported == Some(false));
    if unsupported(author) || unsupported(reviewer) {
        return None;
    }
    match (position(author), position(reviewer)) {
        (Some((a, a_last)), Some((r, r_last))) => match (r * a_last).cmp(&(a * r_last)) {
            Ordering::Greater => None,
            Ordering::Equal => Some(EffortWarning::Equal),
            Ordering::Less => Some(EffortWarning::Lower),
        },
        _ => Some(EffortWarning::Unresolved),
    }
}

pub fn finding_shape_warnings(report: &str) -> Vec<crate::review_policy::FindingShapeWarning> {
    let lines = directive_lines_of(report);
    let findings: Vec<&String> = lines
        .iter()
        .filter(|line| has_location(line) && !is_finding_directive(line))
        .collect();
    if findings.is_empty() {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    let count = findings.iter().filter(|line| !has_severity(line)).count();
    if count > 0 {
        warnings.push(FindingShapeWarning::FindingSeverityMissing { count });
    }
    if !has_not_checked_line(report) {
        warnings.push(FindingShapeWarning::NotCheckedMissing);
    }
    warnings
}

pub fn rework_path(max_rounds: u32) -> crate::review_policy::ReworkPath {
    if max_rounds <= QUALITY5_MAX_ROUNDS {
        ReworkPath::Quality5
    } else {
        ReworkPath::RetainedConfigured
    }
}

pub fn default_max_rework_rounds() -> u32 {
    DEFAULT_MAX_REWORK_ROUNDS
}

use crate::orch_evidence::{boundary, js_trim_start, starts_word};
use crate::review_directives::directive_lines_of;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, wefton_error};
use wefton_foundation::name_bounds::is_js_space;
use wefton_foundation::redact::held_value_registry;

const QUALITY5_MAX_ROUNDS: u32 = 5;
const DEFAULT_MAX_REWORK_ROUNDS: u32 = 3;
const DEFAULT_EFFORT_LADDER: [&str; 8] = [
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
const FINDING_DIRECTIVES: [&str; 6] = [
    "VERDICT",
    "CHECK",
    "QUESTION",
    "TASK_REPORT",
    "REVIEW",
    "SEND",
];

fn field<'a>(record: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match record {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

fn diverse(author: &JsonValue, reviewer: &JsonValue, mode: &DiversityMode) -> bool {
    let key = match mode {
        DiversityMode::Off | DiversityMode::AutoNone | DiversityMode::AutoUnavailable => {
            return true;
        }
        DiversityMode::AutoModel => {
            let (left, right) = (
                field(author, "reviewResolvedModel"),
                field(reviewer, "reviewResolvedModel"),
            );
            if let (Some(left), Some(right)) =
                (left.filter(|v| truthy(v)), right.filter(|v| truthy(v)))
            {
                return !strict_equal(left, right);
            }
            "runtimePluginId"
        }
        DiversityMode::AutoRuntime | DiversityMode::Runtime => "runtimePluginId",
        DiversityMode::Model | DiversityMode::Auto => "reviewResolvedModel",
    };
    match (field(author, key), field(reviewer, key)) {
        (Some(JsonValue::String(left)), Some(JsonValue::String(right))) => {
            !left.is_empty() && !right.is_empty() && left != right
        }
        _ => false,
    }
}

fn truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(b) => *b,
        JsonValue::Number(_) => number(value).is_some_and(|n| n != 0.0 && !n.is_nan()),
        JsonValue::String(s) => !s.is_empty(),
        JsonValue::Array(_) | JsonValue::Object(_) => true,
    }
}

fn number(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Float(f)) => Some(*f),
        _ => None,
    }
}

fn strict_equal(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (JsonValue::Number(_), JsonValue::Number(_)) => number(left) == number(right),
        (JsonValue::Array(_) | JsonValue::Object(_), _) => false,
        _ => left == right,
    }
}

fn position(choice: Option<&EffortChoice>) -> Option<(u128, u128)> {
    let default: Vec<String> = DEFAULT_EFFORT_LADDER
        .iter()
        .map(|level| level.to_string())
        .collect();
    let levels = choice.and_then(|c| c.levels.as_ref()).unwrap_or(&default);
    let effort = choice.and_then(|c| c.effort.as_ref())?;
    let index = levels.iter().position(|level| level == effort)?;
    (levels.len() >= 2).then(|| (index as u128, (levels.len() - 1) as u128))
}

fn has_location(line: &str) -> bool {
    line.match_indices(':').any(|(at, _)| {
        line[..at]
            .chars()
            .next_back()
            .is_some_and(|c| !is_js_space(c))
            && line[at + 1..].starts_with(|c: char| c.is_ascii_digit())
    })
}

fn is_finding_directive(line: &str) -> bool {
    let upper = js_trim_start(line).to_ascii_uppercase();
    FINDING_DIRECTIVES
        .iter()
        .any(|keyword| starts_word(&upper, keyword))
}

fn has_severity(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    ["must", "should", "nice"].iter().any(|word| {
        lower
            .match_indices(word)
            .any(|(at, _)| boundary(&lower, at) && boundary(&lower, at + word.len()))
    })
}

fn has_not_checked_line(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let starts = std::iter::once(0).chain(
        lower
            .char_indices()
            .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .map(|(at, c)| at + c.len_utf8()),
    );
    starts.into_iter().any(|at| {
        js_trim_start(&lower[at..])
            .strip_prefix("not checked")
            .is_some_and(|rest| js_trim_start(rest).starts_with(':'))
    })
}
