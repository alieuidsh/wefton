#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneSource {
    Flag,
    Setting,
    Host,
    UtcFallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayZone {
    pub name: String,
    pub source: crate::present::ZoneSource,
    pub offset_minutes: Option<i32>,
}

pub fn display_zone_setting_key() -> Result<String, wefton_foundation::core_error::WeftonError> {
    Ok("display_zone".to_string())
}

fn unknown_zone_error() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "unknown zone: use UTC or a fixed offset +HH:MM (for example +08:00) / 未知時區：請使用 UTC 或固定偏移 +HH:MM（例如 +08:00）"
            .to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("usage_error".into()),
        )]),
    }
}

fn parse_zone_offset(raw: &str) -> Option<i32> {
    let bytes = raw.as_bytes();
    if bytes.len() != 6 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if bytes[3] != b':' {
        return None;
    }
    for byte in [&bytes[1], &bytes[2], &bytes[4], &bytes[5]] {
        if !byte.is_ascii_digit() {
            return None;
        }
    }
    let hours = i32::from(bytes[1] - b'0') * 10 + i32::from(bytes[2] - b'0');
    let minutes = i32::from(bytes[4] - b'0') * 10 + i32::from(bytes[5] - b'0');
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

fn parse_display_zone(
    raw: &str,
    source: crate::present::ZoneSource,
) -> Result<crate::present::DisplayZone, wefton_foundation::core_error::WeftonError> {
    if raw.eq_ignore_ascii_case("utc") {
        return Ok(crate::present::DisplayZone {
            name: "UTC".into(),
            source,
            offset_minutes: None,
        });
    }
    if let Some(offset) = parse_zone_offset(raw) {
        return Ok(crate::present::DisplayZone {
            name: raw.to_string(),
            source,
            offset_minutes: Some(offset),
        });
    }
    Err(unknown_zone_error())
}

pub fn resolve_display_zone(
    flag: Option<&str>,
    setting: Option<&str>,
    host_zone: Option<&str>,
) -> Result<crate::present::DisplayZone, wefton_foundation::core_error::WeftonError> {
    use crate::present::ZoneSource;
    if let Some(raw) = flag {
        return parse_display_zone(raw, ZoneSource::Flag);
    }
    if let Some(raw) = setting {
        return parse_display_zone(raw, ZoneSource::Setting);
    }
    if let Some(raw) = host_zone {
        return parse_display_zone(raw, ZoneSource::Host);
    }
    Ok(crate::present::DisplayZone {
        name: "UTC".into(),
        source: ZoneSource::UtcFallback,
        offset_minutes: None,
    })
}

pub fn format_usage_instant(
    instant: std::time::SystemTime,
    zone: &crate::present::DisplayZone,
) -> String {
    let offset = zone
        .offset_minutes
        .filter(|offset| (-1439..=1439).contains(offset));
    let utc = zone.name.is_empty() || zone.name.eq_ignore_ascii_case("UTC");
    let minutes = if utc { 0 } else { offset.unwrap_or(0) };
    let duration = std::time::Duration::from_secs(u64::from(minutes.unsigned_abs()) * 60);
    let adjusted = if minutes < 0 {
        instant.checked_sub(duration)
    } else {
        instant.checked_add(duration)
    };
    let Some(adjusted) = adjusted else {
        return format!(
            "{} UTC time_zone_unresolved_using_utc",
            quota_utc_timestamp(instant)
        );
    };
    let iso = quota_utc_timestamp(adjusted);
    let date = iso.replace('T', " ");
    let local = date.get(..16).unwrap_or(&date);
    if utc {
        format!("{local} UTC")
    } else if offset.is_some() {
        format!("{local} {}", crate::digest_view::escape_value(&zone.name))
    } else {
        format!("{local} UTC time_zone_unresolved_using_utc")
    }
}

pub fn quota_row_line(
    label: &str,
    reading: &wefton_contracts::usage_records::QuotaReading,
    now: std::time::SystemTime,
    zone: &crate::present::DisplayZone,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let (used_en, used_zh) = percent_text(reading.used_percent);
    let (remaining_en, remaining_zh) = percent_text(reading.remaining_percent);
    let (reset_en, reset_zh) = match reading.reset_at_utc {
        Some(instant) => {
            let text = format_usage_instant(instant, zone);
            (text.clone(), text)
        }
        None => ("not known".to_string(), "不知道".to_string()),
    };
    let measured = format_usage_instant(reading.observed_at_utc, zone);
    let age_secs = now
        .duration_since(reading.observed_at_utc)
        .map(|age| age.as_secs())
        .unwrap_or(0);
    let reason = if reading.used_percent.is_none()
        || reading.remaining_percent.is_none()
        || reading.reset_at_utc.is_none()
    {
        "usage_field_not_known"
    } else {
        "usage_quota_reading_ready"
    };
    let pool = crate::digest_view::escape_value(&reading.quota.pool);
    let window = crate::digest_view::escape_value(&reading.quota.window);
    let label = crate::digest_view::escape_value(label);
    Ok(format!(
        "{label} pool={pool} window={window} used={used_en} remaining={remaining_en} reset={reset_en} measured={measured} age={age_secs}s (reason: {reason}) / {label} 配額池={pool} 窗口={window} 已用={used_zh} 剩餘={remaining_zh} 重設={reset_zh} 量測={measured} 年齡={age_secs} 秒（原因：{reason}）"
    ))
}

/// A percent as a person reads it. What is not nought never shows as nought,
/// and what is not all never shows as all.
pub fn shown_percent(value: f64) -> String {
    if value > 0.0 && value < 0.1 {
        "<0.1%".into()
    } else if value < 100.0 && value > 99.9 {
        ">99.9%".into()
    } else {
        format!("{value:.1}%")
    }
}

fn percent_text(value: Option<f64>) -> (String, String) {
    match value.filter(|v| v.is_finite()) {
        Some(v) => {
            let text = shown_percent(v);
            (text.clone(), text)
        }
        None => ("not known".to_string(), "不知道".to_string()),
    }
}

pub fn status_line(
    runtime: &str,
    health: &wefton_contracts::usage_records::UsageBindingHealth,
    alerts_pending: u64,
    alerts_delivered: u64,
    zone: &crate::present::DisplayZone,
    language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::usage_check_records::Language;
    let attempt_text = format_usage_instant(health.latest_attempt.observed_at_utc, zone);
    let status_text = match health.latest_attempt.status {
        wefton_contracts::usage_records::ReadAttemptStatus::Success => "success",
        wefton_contracts::usage_records::ReadAttemptStatus::Partial => "partial",
        wefton_contracts::usage_records::ReadAttemptStatus::Failed => "failed",
    };
    let runtime = crate::digest_view::escape_value(runtime);
    let en = format!(
        "{runtime}: last attempt {status_text} at {attempt_text}, alerts {alerts_pending} pending / {alerts_delivered} delivered (reason: usage_status_line_ready)"
    );
    let zh = format!(
        "{runtime}：最後嘗試{status_text}於 {attempt_text}，提醒待送 {alerts_pending}／已送 {alerts_delivered}（原因：usage_status_line_ready）"
    );
    Ok(match language {
        Language::En => format!("{en} / {zh}"),
        Language::ZhTw => format!("{zh} / {en}"),
    })
}

pub fn read_failure_line(
    _label: &str,
    _reason: crate::read_parse::ReadFailureReason,
    _stage: crate::read_parse::ReadStage,
    _exit: Option<i32>,
    _last_success: Option<std::time::SystemTime>,
    _zone: &crate::present::DisplayZone,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_read_failure_line_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn usage_reason_text(
    reason: &str,
    language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::usage_check_records::Language;
    let (english, chinese) = match reason {
        "wefton_does_not_capture_tokens_yet" => (
            "Wefton does not capture token usage yet",
            "Wefton 尚未擷取權杖用量",
        ),
        "runtime_did_not_report_tokens" => (
            "the runtime did not report token usage",
            "執行環境未回報權杖用量",
        ),
        "usage_turns_ledger_unreadable" => {
            ("the turn ledger could not be read", "無法讀取回合帳本")
        }
        "usage_token_reasons_mixed" => (
            "the group's turns have different token reasons",
            "群組回合的權杖原因不同",
        ),
        _ => {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "not supported in this release".into(),
                details: std::collections::BTreeMap::from([
                    (
                        "reason".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "usage_reason_text_not_in_first_release".into(),
                        ),
                    ),
                    (
                        "message_zh_tw".into(),
                        wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
                    ),
                ]),
            });
        }
    };
    Ok(match language {
        Language::En => {
            format!("{english} (reason: {reason}) / {chinese}（原因：{reason}）")
        }
        Language::ZhTw => {
            format!("{chinese}（原因：{reason}）/ {english} (reason: {reason})")
        }
    })
}

/// A community resource, shown only when Codex is close to or at its limit.
pub const CODEX_RESET_NOTICE: &str = "Extra resets of Codex are announced at https://codex-reset.com (a community site, not by OpenAI) / Codex 的額外重設會公布於 https://codex-reset.com（社群網站，非 OpenAI 經營）";

pub fn quota_hold_text(
    runtime: &str,
    pool: &str,
    resets_at: Option<std::time::SystemTime>,
    agent: &str,
    _language: wefton_contracts::usage_check_records::Language,
) -> String {
    let kind = if pool.to_lowercase().contains("free") {
        "free"
    } else {
        "subscription"
    };
    let reset = resets_at
        .map(|instant| format!("resets at {}", quota_utc_timestamp(instant)))
        .unwrap_or_else(|| "reset time unknown".to_string());
    // The leader that holds the project's live lease may resume like a
    // person (the resume gate asks `may_lead`): the hint names both.
    let (who, _) = wefton_contracts::actor_hint::who_may(
        wefton_contracts::actor_hint::CommandActors::LeaderAndPerson,
    );
    let resume = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "resume"])
        .arg(agent)
        .flag_raw("actor", who);
    let mut text = format!(
        "{runtime} has used up its {kind} quota ({reset}); Wefton holds it until then; to retry now: {resume}"
    );
    if runtime == "openai.codex" {
        text.push('\n');
        text.push_str(CODEX_RESET_NOTICE);
    }
    text
}

pub fn quota_utc_timestamp(instant: std::time::SystemTime) -> String {
    use std::time::UNIX_EPOCH;
    let millis = match instant.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i128,
        Err(error) => -((error.duration().as_nanos() as i128 + 999_999) / 1_000_000),
    };
    let days = millis.div_euclid(86_400_000);
    let within = millis.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i128::from(month <= 2);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    let hour = within / 3_600_000;
    let minute = within / 60_000 % 60;
    let second = within / 1_000 % 60;
    let ms = within % 1_000;
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

pub fn alert_text(
    _alert: &wefton_contracts::usage_check_records::UsageAlert,
    _label: &str,
    _zone: &crate::present::DisplayZone,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_alert_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn reset_text(
    _reset: &wefton_contracts::usage_check_records::WindowReset,
    _label: &str,
    _zone: &crate::present::DisplayZone,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_reset_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn scope_note(
    _alert: &wefton_contracts::usage_check_records::UsageAlert,
    _rows: &[crate::read_parse::ParsedWindow],
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_scope_note_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn countdown_text(
    _label: &str,
    _reading: &wefton_contracts::usage_records::QuotaReading,
    _hours_left: u64,
    _credits: Option<&crate::read_parse::ResetCredits>,
    _zone: &crate::present::DisplayZone,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_countdown_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn usage_notice_line(text: &str) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        text,
        &wefton_foundation::redact::held_value_registry(),
    );
    let mut cleaned = String::new();
    for ch in scrubbed.chars() {
        if ch.is_control() {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "usage notice line is empty / 用量提醒內容為空".into(),
            details: std::collections::BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("usage_notice_line_empty".into()),
                ),
                (
                    "message_zh_tw".into(),
                    JsonValue::String("用量提醒內容為空".into()),
                ),
            ]),
        });
    }
    let mut end = cleaned.len().min(4096);
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    Ok(cleaned[..end].to_string())
}

/// Serialize a JSON value as compact JSON text (non-finite floats become `null`).
pub fn json_text(value: &wefton_foundation::core_error::JsonValue) -> String {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(JsonNumber::Signed(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Float(n)) => {
            if n.is_finite() {
                let text = format!("{n}");
                if text.contains('.') || text.contains('e') || text.contains('E') {
                    text
                } else {
                    format!("{text}.0")
                }
            } else {
                "null".to_string()
            }
        }
        JsonValue::String(text) => json_string(text),
        JsonValue::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json_text(item));
            }
            out.push(']');
            out
        }
        JsonValue::Object(map) => {
            let mut out = String::from("{");
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json_string(key));
                out.push(':');
                out.push_str(&json_text(item));
            }
            out.push('}');
            out
        }
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

mod status;
pub use status::{digest_rows_text, digest_rows_text_with};

pub fn health_notice_text(
    _binding: &str,
    _reason: crate::read_parse::ReadFailureReason,
    _cached: bool,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_health_notice_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn digest_actor_refused_text(
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_digest_actor_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}

pub fn digest_invalid_input_text(
    _detail: &str,
    _language: wefton_contracts::usage_check_records::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_digest_input_text_not_in_first_release".into(),
                ),
            ),
            (
                "message_zh_tw".into(),
                wefton_foundation::core_error::JsonValue::String("此版本不支援".into()),
            ),
        ]),
    })
}
