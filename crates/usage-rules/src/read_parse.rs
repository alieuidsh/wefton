use crate::token_interval::{answer_lines, is_id_two, js_number, object_at, parse_json, text_of};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

type JsonMap = BTreeMap<String, JsonValue>;

const SOURCE_FAMILIES_JSON: &str = include_str!("../../../assets/usage/source_families.json");
const FAMILY_KEYS: &str = "runtime kind label agent command args stdin until percent_meaning field_path \n    used_percent_field reset_field reason_field windows pool field experimental version evidence \
    probe_beside_turns read_when";
const MAX_TIME_MS: f64 = 8.64e15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFamilyKind {
    RpcJson,
    JsonPercentWindows,
    JsonWindows,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PercentMeaning {
    Used,
    Remaining,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFamily {
    pub runtime: String,
    pub kind: crate::read_parse::SourceFamilyKind,
    pub label: String,
    pub agent: String,
    pub command: String,
    pub args: Vec<String>,
    pub stdin: Vec<String>,
    pub until: Option<String>,
    pub percent_meaning: Option<crate::read_parse::PercentMeaning>,
    pub field_path: Vec<String>,
    pub used_percent_field: Option<String>,
    pub reset_field: Option<String>,
    pub reason_field: Option<String>,
    pub windows: std::collections::BTreeMap<String, String>,
    pub pool: Option<String>,
    pub field: Option<String>,
    pub experimental: bool,
    pub version: Option<String>,
    pub evidence: Vec<String>,
}

pub fn source_families()
-> Result<Vec<crate::read_parse::SourceFamily>, wefton_foundation::core_error::WeftonError> {
    load_families(SOURCE_FAMILIES_JSON)
}

/// Whether a runtime's usage is asked between its turns, never beside one.
pub fn read_between_turns(runtime: &str) -> bool {
    family_value(runtime, "read_when")
        .is_some_and(|value| text_of(Some(&value)) == Some("between_turns"))
}

/// Whether there is a declared non-turn usage reader for this runtime.
pub fn has_source_family(runtime: &str) -> bool {
    family_value(runtime, "kind").is_some()
}

fn family_value(runtime: &str, key: &str) -> Option<JsonValue> {
    let Some(JsonValue::Object(root)) = parse_json(SOURCE_FAMILIES_JSON) else {
        return None;
    };
    let Some(JsonValue::Array(families)) = root.get("source_families") else {
        return None;
    };
    families.iter().find_map(|family| match family {
        JsonValue::Object(family) if text_of(family.get("runtime")) == Some(runtime) => {
            family.get(key).cloned()
        }
        _ => None,
    })
}

/// Whether a runtime's usage command may run while turns of it run, and why.
/// It may only where its entry says so.
pub fn probe_beside_turns(runtime: &str) -> (bool, String) {
    let no = (false, "nothing says its sign-in allows it".to_string());
    let Some(JsonValue::Object(rule)) = family_value(runtime, "probe_beside_turns") else {
        return no;
    };
    (
        rule.get("allowed") == Some(&JsonValue::Bool(true)),
        text_of(rule.get("why")).unwrap_or_default().to_string(),
    )
}

pub fn select_family(
    families: &[crate::read_parse::SourceFamily],
    runtime: &str,
) -> Option<crate::read_parse::SourceFamily> {
    families
        .iter()
        .find(|family| family.runtime == runtime)
        .cloned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedWindow {
    pub runtime: String,
    pub pool: String,
    pub window: String,
    pub remaining_percent: f64,
    pub used_percent: f64,
    pub resets_at: std::time::SystemTime,
    pub limited: Option<bool>,
    pub experimental: bool,
    /// The models that share this limit (`a|b|c`), where the source names them.
    pub model_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseOutcome {
    Windows(Vec<crate::read_parse::ParsedWindow>),
    NoData,
    ParseFailure,
    QueryFailed(String),
}

pub fn parse_source_output(
    family: &crate::read_parse::SourceFamily,
    text: &str,
) -> crate::read_parse::ParseOutcome {
    if matches!(
        family.runtime.as_str(),
        "xai.grok" | "google.agy" | "github.copilot"
    ) {
        return match crate::answers::read_answer(family, text) {
            Ok(answer) => match answer.unreadable.first() {
                Some(unread) if answer.rows.is_empty() => {
                    ParseOutcome::QueryFailed(format!("not_readable:{}", unread.field))
                }
                _ => ParseOutcome::Windows(answer.rows),
            },
            Err(code) if code == "no_data" => ParseOutcome::NoData,
            Err(code) if code == "parse_failure" => ParseOutcome::ParseFailure,
            Err(code) => ParseOutcome::QueryFailed(code),
        };
    }
    if let Some(parser) = crate::source_extension::additional_family_parser(family) {
        return parser.parse(family, text);
    }
    if text.trim().is_empty() {
        return ParseOutcome::NoData;
    }
    match family.kind {
        SourceFamilyKind::RpcJson => crate::source_extension::parse_rpc(family, text),
        SourceFamilyKind::JsonPercentWindows => {
            crate::source_extension::parse_meters(family, text, false)
        }
        SourceFamilyKind::JsonWindows => crate::source_extension::parse_meters(family, text, true),
        SourceFamilyKind::Text => crate::source_extension::parse_text(family, text),
    }
}

pub trait SourceFamilyParser {
    fn kind(&self) -> crate::read_parse::SourceFamilyKind;
    fn parse(
        &self,
        _family: &crate::read_parse::SourceFamily,
        _text: &str,
    ) -> crate::read_parse::ParseOutcome;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFailureReason {
    ReadFailure,
    ParseFailure,
    Timeout,
    CredentialAccess,
    Unsupported,
    Unverified,
    NoData,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadStage {
    Launch,
    Query,
    Parse,
}

pub fn reason_code(reason: crate::read_parse::ReadFailureReason) -> String {
    match reason {
        ReadFailureReason::ReadFailure => "read_failure",
        ReadFailureReason::ParseFailure => "parse_failure",
        ReadFailureReason::Timeout => "timeout",
        ReadFailureReason::CredentialAccess => "credential_access",
        ReadFailureReason::Unsupported => "unsupported",
        ReadFailureReason::Unverified => "unverified",
        ReadFailureReason::NoData => "no_data",
    }
    .to_string()
}

pub fn no_usage_data_reason() -> String {
    "no_usage_data_in_the_reply".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetCredits {
    pub available: u64,
    pub earliest_expires_at: Option<std::time::SystemTime>,
    pub title: Option<String>,
}

pub fn parse_reset_credits(text: &str) -> Option<crate::read_parse::ResetCredits> {
    let answer = answer_lines(text).find(|line| is_id_two(line.get("id")))?;
    let credits = match object_at(&answer, &["result", "rateLimitResetCredits"])?.get("credits") {
        Some(JsonValue::Array(credits)) => credits,
        _ => return None,
    };
    let open: Vec<&JsonMap> = credits
        .iter()
        .filter_map(|credit| match credit {
            JsonValue::Object(map) if text_of(map.get("status")) == Some("available") => Some(map),
            _ => None,
        })
        .collect();
    let expiry = |credit: &JsonMap| {
        js_number(credit.get("expiresAt"))
            .and_then(|seconds| time_of_ms(seconds * 1000.0).map(|_| seconds * 1000.0))
    };
    let earliest = open
        .iter()
        .filter_map(|credit| expiry(credit))
        .reduce(f64::min);
    let first = open
        .iter()
        .find(|credit| expiry(credit) == earliest)
        .or(open.first())?;
    Some(ResetCredits {
        available: open.len() as u64,
        earliest_expires_at: earliest.and_then(time_of_ms),
        title: text_of(first.get("title")).map(|title| title.chars().take(60).collect()),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedWindow {
    pub quota: wefton_contracts::usage_records::QuotaIdentity,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub reset_at_utc: Option<std::time::SystemTime>,
    pub reset_semantics: wefton_contracts::usage_records::ResetSemantics,
    pub basis: wefton_contracts::usage_records::MeasurementBasis,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedRead {
    pub windows: Vec<crate::read_parse::NormalizedWindow>,
    pub completeness: wefton_contracts::usage_records::ReadingCompleteness,
    pub missing: Vec<String>,
    pub reason: Option<crate::read_parse::ReadFailureReason>,
    pub stage: Option<crate::read_parse::ReadStage>,
}

pub fn normalize_read(
    binding: &wefton_contracts::usage_records::UsageBinding,
    applicable_windows: &[String],
    outcome: &crate::read_parse::ParseOutcome,
) -> crate::read_parse::NormalizedRead {
    let (reason, stage) = match outcome {
        ParseOutcome::Windows(rows) if !rows.is_empty() => {
            return normalized_rows(binding, applicable_windows, rows);
        }
        ParseOutcome::Windows(_) | ParseOutcome::NoData => {
            (ReadFailureReason::NoData, ReadStage::Parse)
        }
        ParseOutcome::ParseFailure => (ReadFailureReason::ParseFailure, ReadStage::Parse),
        ParseOutcome::QueryFailed(_) => (ReadFailureReason::ReadFailure, ReadStage::Query),
    };
    NormalizedRead {
        windows: Vec::new(),
        completeness: ReadingCompleteness::Unknown,
        missing: distinct(applicable_windows.iter().map(String::as_str)),
        reason: Some(reason),
        stage: Some(stage),
    }
}

fn refuse(what: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("the usage source-family registry is malformed: {what}"),
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn load_families(text: &str) -> Result<Vec<SourceFamily>, WeftonError> {
    let root = match parse_json(text) {
        Some(JsonValue::Object(root)) => root,
        _ => return Err(refuse("not a JSON object")),
    };
    if root.keys().any(|key| key != "source_families") {
        return Err(refuse("unknown top-level key"));
    }
    let Some(JsonValue::Array(rows)) = root.get("source_families") else {
        return Err(refuse("source_families is not a list"));
    };
    let mut families: Vec<SourceFamily> = Vec::new();
    for row in rows {
        let family = family_of(row)
            .ok_or_else(|| refuse("a row has a missing, unknown or invalid field"))?;
        if families.iter().any(|known| known.runtime == family.runtime) {
            return Err(refuse("a runtime ID is listed twice"));
        }
        families.push(family);
    }
    Ok(families)
}

fn family_of(row: &JsonValue) -> Option<SourceFamily> {
    let JsonValue::Object(map) = row else {
        return None;
    };
    if map
        .keys()
        .any(|key| !FAMILY_KEYS.split_whitespace().any(|known| known == key))
    {
        return None;
    }
    let required = |key: &str| match map.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => None,
    };
    let optional = |key: &str| match map.get(key) {
        None | Some(JsonValue::Null) => Some(None),
        Some(JsonValue::String(value)) => Some(Some(value.clone())),
        _ => None,
    };
    let list = |key: &str| match map.get(key) {
        None => Some(Vec::new()),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| text_of(Some(item)).map(str::to_string))
            .collect(),
        _ => None,
    };
    let kind = match required("kind")?.as_str() {
        "rpc_json" => SourceFamilyKind::RpcJson,
        "json_percent_windows" => SourceFamilyKind::JsonPercentWindows,
        "json_windows" => SourceFamilyKind::JsonWindows,
        "text" => SourceFamilyKind::Text,
        _ => return None,
    };
    let percent_meaning = match optional("percent_meaning")?.as_deref() {
        None => None,
        Some("used") => Some(PercentMeaning::Used),
        Some("remaining") => Some(PercentMeaning::Remaining),
        Some(_) => return None,
    };
    let windows = match map.get("windows") {
        None => BTreeMap::new(),
        Some(JsonValue::Object(windows)) => windows
            .iter()
            .map(|(key, window)| {
                text_of(Some(window)).map(|window| (key.clone(), window.to_string()))
            })
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    let experimental = match map.get("experimental") {
        None => false,
        Some(JsonValue::Bool(flag)) => *flag,
        Some(_) => return None,
    };
    Some(SourceFamily {
        runtime: required("runtime")?,
        kind,
        label: required("label")?,
        agent: required("agent")?,
        command: required("command")?,
        args: list("args")?,
        stdin: list("stdin")?,
        until: optional("until")?,
        percent_meaning,
        field_path: list("field_path")?,
        used_percent_field: optional("used_percent_field")?,
        reset_field: optional("reset_field")?,
        reason_field: optional("reason_field")?,
        windows,
        pool: optional("pool")?,
        field: optional("field")?,
        experimental,
        version: optional("version")?,
        evidence: list("evidence")?,
    })
}

pub(crate) fn time_of_ms(ms: f64) -> Option<SystemTime> {
    if !ms.is_finite() || ms.abs() > MAX_TIME_MS {
        return None;
    }
    let whole = Duration::from_millis(ms.abs().trunc() as u64);
    if ms >= 0.0 {
        UNIX_EPOCH.checked_add(whole)
    } else {
        UNIX_EPOCH.checked_sub(whole)
    }
}

pub(crate) fn parse_iso_ms(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let d = |from: usize, len: usize| -> Option<i64> {
        b.get(from..from + len)?.iter().try_fold(0i64, |n, c| {
            c.is_ascii_digit().then(|| n * 10 + i64::from(c - b'0'))
        })
    };
    let (year, month, day) = (d(0, 4)?, d(5, 2)?, d(8, 2)?);
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let md = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day < 1 || day > md[(month - 1) as usize] {
        return None;
    }
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    if b.len() == 10 {
        return Some((days * 86_400_000) as f64);
    }
    let (hour, minute) = (d(11, 2)?, d(14, 2)?);
    if b.get(10) != Some(&b'T') || b.get(13) != Some(&b':') {
        return None;
    }
    let (mut at, mut sec, mut ms) = (16, 0, 0);
    if b.get(at) == Some(&b':') {
        sec = d(at + 1, 2)?;
        at += 3;
        if b.get(at) == Some(&b'.') {
            let digits = b[at + 1..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if digits == 0 {
                return None;
            }
            ms = (0..3).try_fold(0, |n, k| {
                Some(n * 10 + if k < digits { d(at + 1 + k, 1)? } else { 0 })
            })?;
            at += 1 + digits;
        }
    }
    let off = match &b[at..] {
        b"Z" => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (h, m) = (d(at + 1, 2)?, d(at + 4, 2)?);
            if h > 23 || m > 59 {
                return None;
            }
            (h * 60 + m) * if *sign == b'+' { 1 } else { -1 }
        }
        _ => return None,
    };
    let midnight = hour == 24 && minute == 0 && sec == 0 && ms == 0;
    if (hour > 23 && !midnight) || minute > 59 || sec > 59 {
        return None;
    }
    Some((days * 86_400_000 + ((hour * 60 + minute - off) * 60 + sec) * 1000 + ms) as f64)
}

fn distinct<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !out.iter().any(|known| known == name) {
            out.push(name.to_string());
        }
    }
    out
}

fn normalized_rows(
    binding: &UsageBinding,
    applicable: &[String],
    rows: &[ParsedWindow],
) -> NormalizedRead {
    let windows = rows
        .iter()
        .map(|row| NormalizedWindow {
            quota: QuotaIdentity {
                project_id: binding.project_id.clone(),
                runtime_or_route_id: binding.runtime_or_route_id.clone(),
                opaque_source_id: binding.opaque_source_binding.clone(),
                pool: row.pool.clone(),
                window: row.window.clone(),
                model_scope: if binding.runtime_or_route_id == "openai.codex" {
                    row.model_scope.clone()
                } else {
                    row.model_scope.clone().or_else(|| {
                        binding
                            .pool_model_associations
                            .iter()
                            .find(|association| association.pool == row.pool)
                            .and_then(|association| association.model_scope.clone())
                    })
                },
            },
            used_percent: Some(row.used_percent),
            remaining_percent: Some(row.remaining_percent),
            reset_at_utc: Some(row.resets_at),
            reset_semantics: if binding.runtime_or_route_id == "openai.codex"
                && !crate::default_pools::unknown_codex_window(&row.runtime, &row.window)
            {
                ResetSemantics::FixedReset
            } else {
                ResetSemantics::Unknown
            },
            basis: MeasurementBasis::Measured,
        })
        .collect();
    let missing = distinct(
        applicable
            .iter()
            .map(String::as_str)
            .filter(|window| !rows.iter().any(|row| row.window == *window)),
    );
    let completeness = if applicable.is_empty() {
        ReadingCompleteness::Unknown
    } else if missing.is_empty() {
        ReadingCompleteness::Complete
    } else {
        ReadingCompleteness::Partial
    };
    NormalizedRead {
        windows,
        completeness,
        missing,
        reason: None,
        stage: None,
    }
}
