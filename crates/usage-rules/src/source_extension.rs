use crate::read_parse::{
    ParseOutcome, ParsedWindow, PercentMeaning, SourceFamily, parse_iso_ms, time_of_ms,
};
use crate::token_interval::{answer_lines, finite, is_id_two, parse_json, text_of};
use std::time::SystemTime;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub fn additional_family_parser(
    _family: &crate::read_parse::SourceFamily,
) -> Option<Box<dyn crate::read_parse::SourceFamilyParser>> {
    None
}

fn window_row(
    family: &SourceFamily,
    pool: &str,
    window: &str,
    used: f64,
    resets_at: SystemTime,
) -> ParsedWindow {
    // Kept as given: it is rounded only where it is shown.
    let used = used.clamp(0.0, 100.0);
    ParsedWindow {
        runtime: family.runtime.clone(),
        pool: pool.to_string(),
        window: window.to_string(),
        remaining_percent: 100.0 - used,
        used_percent: used,
        resets_at,
        limited: None,
        experimental: false,
        model_scope: None,
    }
}

fn outcome_of(rows: Vec<ParsedWindow>) -> ParseOutcome {
    if rows.is_empty() {
        ParseOutcome::NoData
    } else {
        ParseOutcome::Windows(rows)
    }
}

pub(crate) fn parse_rpc(family: &SourceFamily, text: &str) -> ParseOutcome {
    let (mut result, mut failure) = (None, None);
    for line in answer_lines(text).filter(|line| is_id_two(line.get("id"))) {
        match (line.get("result"), line.get("error")) {
            (Some(answer), _) => result = Some(answer.clone()),
            (None, Some(error)) if !matches!(error, JsonValue::Null) => {
                failure = Some(error.clone())
            }
            _ => {}
        }
    }
    let Some(answer @ JsonValue::Object(_)) = result else {
        return match failure {
            Some(error) => ParseOutcome::QueryFailed(query_failed_code(&error)),
            None => ParseOutcome::ParseFailure,
        };
    };
    let mut rows: Vec<ParsedWindow> = Vec::new();
    for limit in wefton_contracts::codex_quota::limits(&answer) {
        let pool = crate::answers::outside_text(limit.id);
        let scope = limit.model_scope();
        for slot in ["primary", "secondary"] {
            let Some(JsonValue::Object(part)) = limit.fields.get(slot) else {
                continue;
            };
            let (Some(used), Some(reset)) = (
                finite(part.get("usedPercent")),
                finite(part.get("resetsAt")),
            ) else {
                continue;
            };
            let window = crate::default_pools::codex_window(
                part.get("windowDurationMins")
                    .and_then(|value| match value {
                        JsonValue::Number(number) => number.as_u64(),
                        _ => None,
                    }),
                slot,
            );
            let Some(resets_at) = time_of_ms(reset * 1000.0) else {
                continue;
            };
            let mut row = window_row(family, &pool, &window, used, resets_at);
            row.model_scope = scope.clone();
            // Two slots may have the same duration. Preserve both so a
            // short or exhausted slot can't disappear behind the other.
            if slot == "secondary"
                && rows
                    .iter()
                    .any(|seen| seen.pool == pool && seen.window == window)
            {
                row.window.push_str("_secondary");
            }
            rows.push(row);
        }
    }
    outcome_of(rows)
}

fn query_failed_code(error: &JsonValue) -> String {
    let raw = match error {
        JsonValue::Object(map) => match map.get("code") {
            Some(JsonValue::String(_)) => String::new(),
            Some(JsonValue::Bool(flag)) => flag.to_string(),
            Some(JsonValue::Number(JsonNumber::Signed(code))) => code.to_string(),
            Some(JsonValue::Number(JsonNumber::Unsigned(code))) => code.to_string(),
            Some(JsonValue::Number(JsonNumber::Float(code))) => code.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let mut code = String::new();
    for ch in raw.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            code.push(ch);
        } else if !code.ends_with('_') {
            code.push('_');
        }
    }
    let code: String = code.trim_matches('_').chars().take(12).collect();
    if code.is_empty() {
        "query_failed".to_string()
    } else {
        format!("query_failed_{code}")
    }
}

pub(crate) fn parse_meters(family: &SourceFamily, text: &str, limited_kind: bool) -> ParseOutcome {
    let Some(JsonValue::Object(root)) = parse_json(text) else {
        return ParseOutcome::ParseFailure;
    };
    let fallback: Vec<String> = family.field.iter().cloned().collect();
    let path = if family.field_path.is_empty() && limited_kind {
        &fallback
    } else {
        &family.field_path
    };
    let path = if family.runtime == "meta.muse"
        && matches!(
            root.get("schemaVersion"),
            Some(JsonValue::Number(JsonNumber::Unsigned(1)))
        ) {
        &[][..]
    } else {
        path.as_slice()
    };
    let mut data = match root.get("payload") {
        Some(JsonValue::Object(payload))
            if family.runtime == "meta.muse"
                && text_of(payload.get("kind")) == Some("run_usage") =>
        {
            payload
        }
        _ => &root,
    };
    for key in path {
        data = match data.get(key) {
            None | Some(JsonValue::Null) => return ParseOutcome::NoData,
            Some(JsonValue::Object(inner)) => inner,
            Some(_) => return ParseOutcome::ParseFailure,
        };
    }
    let reason_field = family.reason_field.as_deref().unwrap_or("reason");
    if !limited_kind && !matches!(data.get(reason_field), None | Some(JsonValue::Null)) {
        return ParseOutcome::NoData;
    }
    let pool = family.pool.as_deref().unwrap_or("default");
    let mut rows = Vec::new();
    for (key, window) in &family.windows {
        let Some(JsonValue::Object(meter)) = data.get(key) else {
            continue;
        };
        let present = |name: &str| {
            meter
                .get(name)
                .filter(|value| !matches!(value, JsonValue::Null))
        };
        let (used, raw_reset) = if limited_kind {
            (meter.get("percent"), meter.get("resetsAt"))
        } else {
            let used_field = family
                .used_percent_field
                .as_deref()
                .unwrap_or("usedPercent");
            let reset_field = family.reset_field.as_deref().unwrap_or("resetsAtMs");
            (
                present(used_field)
                    .or_else(|| present("used_percent"))
                    .or_else(|| present("percent")),
                present(reset_field)
                    .or_else(|| present("resets_at_ms"))
                    .or_else(|| present("resetsAt")),
            )
        };
        let Some(used) = finite(used).filter(|used| (0.0..=100.0).contains(used)) else {
            continue;
        };
        let reset = match raw_reset {
            Some(JsonValue::String(iso)) => parse_iso_ms(iso),
            other => finite(other),
        };
        let Some(resets_at) = reset.and_then(time_of_ms) else {
            continue;
        };
        let mut row = window_row(family, pool, window, used, resets_at);
        if limited_kind {
            let limited = match (meter.get("limited"), text_of(meter.get("status"))) {
                (Some(JsonValue::Bool(flag)), _) => *flag,
                (_, Some("rate-limited")) => true,
                (_, Some("ok")) => false,
                _ => continue,
            };
            row.limited = Some(limited);
            row.experimental = family.experimental;
        }
        rows.push(row);
    }
    outcome_of(rows)
}

pub(crate) fn parse_text(family: &SourceFamily, text: &str) -> ParseOutcome {
    let used_meaning = matches!(family.percent_meaning, Some(PercentMeaning::Used));
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let Some((pool, label, percent, resets_at)) = text_line(line.trim()) else {
            continue;
        };
        let lower = label.to_lowercase();
        let five = ["five", "5"].iter().any(|word| {
            lower.match_indices(word).any(|(at, _)| {
                lower[at + word.len()..]
                    .trim_start_matches(|ch: char| ch.is_whitespace() || ch == '-')
                    .starts_with("hour")
            })
        });
        if !five && !lower.contains("week") {
            continue;
        }
        let per_model = lower.starts_with(&pool.to_lowercase());
        let window = if five {
            "five_hour"
        } else if per_model {
            "model_weekly"
        } else {
            "weekly"
        };
        let used = if used_meaning {
            percent
        } else {
            100.0 - percent
        };
        let pool = crate::answers::outside_text(pool.trim());
        rows.push(window_row(family, &pool, window, used, resets_at));
    }
    if rows.is_empty() {
        ParseOutcome::ParseFailure
    } else {
        ParseOutcome::Windows(rows)
    }
}

fn text_line(line: &str) -> Option<(&str, &str, f64, SystemTime)> {
    let (rest, reset) = line.rsplit_once(char::is_whitespace)?;
    let (head, percent) = rest.trim_end().rsplit_once(char::is_whitespace)?;
    let digits = percent.strip_suffix('%')?;
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    if [whole, fraction]
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    if reset.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let resets_at = time_of_ms(parse_iso_ms(reset)?)?;
    let head = head.trim_end();
    let chars: Vec<(usize, char)> = head.char_indices().collect();
    for k in 1..chars.len() {
        let tab = chars[k].1 == '\t';
        let skip = chars[k..]
            .iter()
            .take_while(|(_, ch)| if tab { *ch == '\t' } else { ch.is_whitespace() })
            .count();
        if (tab || skip >= 2) && k + skip < chars.len() {
            let pool = &head[..chars[k].0];
            return Some((
                pool,
                &head[chars[k + skip].0..],
                digits.parse().ok()?,
                resets_at,
            ));
        }
    }
    None
}

#[allow(missing_docs)]
#[derive(Debug, Clone, PartialEq)]
pub struct GrokUsage {
    pub status: String,
    pub plan: String,
    pub period: String,
    pub used_percent: f64,
    pub resets_at: SystemTime,
    pub pay_as_you_go_mode: String,
    pub used_cents: u64,
}

#[allow(missing_docs)]
pub fn parse_grok_usage(text: &str) -> Option<GrokUsage> {
    let JsonValue::Object(root) = parse_json(text)? else {
        return None;
    };
    let JsonValue::Object(pay) = root.get("payAsYouGo")? else {
        return None;
    };
    let string = |map: &std::collections::BTreeMap<String, JsonValue>, key: &str| {
        text_of(map.get(key))
            .map(crate::answers::outside_text)
            .filter(|s| !s.trim().is_empty())
    };
    let used_percent = finite(root.get("usedPercent")).filter(|n| *n >= 0.0)?;
    let used_cents = match pay.get("usedCents")? {
        JsonValue::Number(JsonNumber::Unsigned(n)) => *n,
        _ => return None,
    };
    Some(GrokUsage {
        status: string(&root, "status")?,
        plan: string(&root, "plan")?,
        period: string(&root, "period")?,
        used_percent,
        resets_at: time_of_ms(parse_iso_ms(text_of(root.get("resetsAt"))?)?)?,
        pay_as_you_go_mode: string(pay, "mode")?,
        used_cents,
    })
}

#[allow(missing_docs)]
pub fn grok_hold(
    usage: Option<&GrokUsage>,
    observed_at: SystemTime,
    now: SystemTime,
    threshold: f64,
) -> bool {
    let Some(usage) = usage else { return true };
    if !threshold.is_finite()
        || !(0.0..=100.0).contains(&threshold)
        || now
            .duration_since(observed_at)
            .map_or(true, |age| age > std::time::Duration::from_secs(3600))
    {
        return true;
    }
    usage.used_cents > 0 || usage.used_percent >= threshold
}

#[allow(missing_docs)]
pub const GROK_HOLD_THRESHOLD: f64 = 95.0;

#[allow(missing_docs)]
pub fn grok_billing_notice_key(usage: &GrokUsage, pool: &str) -> Option<String> {
    (usage.used_cents > 0).then(|| {
        let key = crate::notify_once::alert_key("xai.grok", pool, "billing", usage.resets_at, 0);
        crate::notify_once::notify_once_key(crate::notify_once::NotifyOnceKind::Alert, &key)
    })
}

#[allow(missing_docs)]
pub fn codex_usage_exchange<R: std::io::BufRead, W: std::io::Write>(
    family: &SourceFamily,
    reader: &mut R,
    writer: &mut W,
) -> Result<ParseOutcome, wefton_foundation::core_error::WeftonError> {
    let error = |code| {
        wefton_foundation::core_error::wefton_error(
            code,
            "Codex usage exchange failed",
            &std::collections::BTreeMap::new(),
            &wefton_foundation::redact::held_value_registry(),
        )
    };
    let io_error = |_| error(wefton_foundation::core_error::ErrorCode::IoError);
    if family.stdin.len() != 3 {
        return Err(error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
        ));
    }
    writeln!(writer, "{}", family.stdin[0]).map_err(io_error)?;
    writer.flush().map_err(io_error)?;
    let mut initialized = false;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(io_error)? == 0 {
            return Err(error(wefton_foundation::core_error::ErrorCode::IoError));
        }
        let Some(JsonValue::Object(answer)) = parse_json(&line) else {
            return Ok(ParseOutcome::ParseFailure);
        };
        if !initialized {
            if !matches!(
                answer.get("id"),
                Some(JsonValue::Number(JsonNumber::Unsigned(1)))
            ) {
                continue;
            }
            if let Some(error) = answer
                .get("error")
                .filter(|value| !matches!(value, JsonValue::Null))
            {
                return Ok(ParseOutcome::QueryFailed(query_failed_code(error)));
            }
            if !answer.contains_key("result") {
                return Ok(ParseOutcome::ParseFailure);
            }
            writeln!(writer, "{}", family.stdin[1]).map_err(io_error)?;
            writeln!(writer, "{}", family.stdin[2]).map_err(io_error)?;
            writer.flush().map_err(io_error)?;
            initialized = true;
        } else if is_id_two(answer.get("id")) {
            return Ok(parse_rpc(family, &line));
        }
    }
}

#[allow(missing_docs)]
#[derive(Debug, Clone, PartialEq)]
pub struct CodexUsageMetadata {
    pub plan_type: Option<String>,
    pub rate_limit_reached_type: Option<String>,
    pub has_credits: Option<bool>,
    pub unlimited_credits: Option<bool>,
    pub credit_balance: Option<String>,
    pub spend_control_reached: Option<bool>,
}

#[allow(missing_docs)]
pub fn parse_codex_metadata(text: &str) -> Option<CodexUsageMetadata> {
    let answer = answer_lines(text).find(|line| is_id_two(line.get("id")))?;
    let JsonValue::Object(result) = answer.get("result")? else {
        return None;
    };
    let JsonValue::Object(limits) = result.get("rateLimits")? else {
        return None;
    };
    let safe = |value: Option<&JsonValue>| {
        text_of(value)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            .map(str::to_owned)
    };
    let credits = match limits.get("credits") {
        Some(JsonValue::Object(credits)) => Some(credits),
        _ => None,
    };
    let boolean = |key: &str| match credits.and_then(|c| c.get(key)) {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    };
    Some(CodexUsageMetadata {
        plan_type: safe(limits.get("planType")),
        rate_limit_reached_type: safe(limits.get("rateLimitReachedType")),
        has_credits: boolean("hasCredits"),
        unlimited_credits: boolean("unlimited"),
        credit_balance: safe(credits.and_then(|c| c.get("balance"))),
        spend_control_reached: match limits.get("spendControlReached") {
            Some(JsonValue::Bool(value)) => Some(*value),
            _ => None,
        },
    })
}

#[cfg(test)]
#[path = "source_extension_tests.rs"]
mod source_extension_tests;
