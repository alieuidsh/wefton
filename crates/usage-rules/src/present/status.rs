use super::*;
fn json_number(value: Option<&wefton_foundation::core_error::JsonValue>) -> Option<f64> {
    use wefton_foundation::core_error::JsonNumber;
    match value {
        Some(wefton_foundation::core_error::JsonValue::Number(JsonNumber::Signed(n))) => {
            Some(*n as f64)
        }
        Some(wefton_foundation::core_error::JsonValue::Number(JsonNumber::Unsigned(n))) => {
            Some(*n as f64)
        }
        Some(wefton_foundation::core_error::JsonValue::Number(JsonNumber::Float(n))) => {
            n.is_finite().then_some(*n)
        }
        _ => None,
    }
}

fn json_text_field<'a>(
    map: &'a std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match map.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(text)) if !text.is_empty() => {
            Some(text)
        }
        _ => None,
    }
}

fn parse_quota_utc_instant(text: &str) -> Option<std::time::SystemTime> {
    use std::time::{Duration, UNIX_EPOCH};
    let bytes = text.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        bytes[range].iter().try_fold(0i64, |value, byte| {
            byte.is_ascii_digit()
                .then(|| value * 10 + i64::from(*byte - b'0'))
        })
    };
    let year = digits(0..4)?;
    let month = digits(5..7)?;
    let day = digits(8..10)?;
    let hour = digits(11..13)?;
    let minute = digits(14..16)?;
    let second = digits(17..19)?;
    let millisecond = digits(20..23)?;
    if year < 1970
        || !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    let adjusted = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted.div_euclid(400);
    let year_of_era = adjusted - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let millis = ((days as u64 * 24 + hour as u64) * 60 + minute as u64) * 60_000
        + second as u64 * 1_000
        + millisecond as u64;
    UNIX_EPOCH.checked_add(Duration::from_millis(millis))
}

fn clean_field(text: wefton_contracts::outside_text::OutsideText, max_chars: usize) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    text.plain_for_person(
        &held,
        wefton_contracts::outside_text::PersonStyle::OneLine,
        max_chars,
    )
}

fn zoned_or_raw(text: &str, render: &dyn Fn(std::time::SystemTime) -> String) -> (String, String) {
    match parse_quota_utc_instant(text) {
        Some(instant) => {
            let rendered = render(instant);
            (rendered.clone(), rendered)
        }
        None => {
            let clean = clean_field(wefton_contracts::outside_text::OutsideText::new(text), 200);
            (clean.clone(), clean)
        }
    }
}

fn json_count(value: Option<&wefton_foundation::core_error::JsonValue>) -> Option<u64> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Some(*n as u64),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Float(n)))
            if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 =>
        {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn count_segment(
    value: Option<u64>,
    reason: Option<&str>,
    english_label: &str,
    chinese_label: &str,
    seen: &mut std::collections::BTreeSet<String>,
) -> (String, String) {
    match (value, reason) {
        (Some(count), _) => (
            format!("{english_label}={count}"),
            format!("{chinese_label}={count}"),
        ),
        (None, Some(code)) => {
            let code = clean_field(wefton_contracts::outside_text::OutsideText::new(code), 200);
            // One sentence per reason for the whole output (live 12-28:
            // every row repeated the same token reason); later rows
            // point back at it.
            if seen.insert(code.clone()) {
                (
                    format!("{english_label}=not known (reason: {code})"),
                    format!("{chinese_label}=不知道（原因：{code}）"),
                )
            } else {
                (
                    format!("{english_label}=not known (same reason as above)"),
                    format!("{chinese_label}=不知道（原因同上）"),
                )
            }
        }
        (None, None) => (
            format!("{english_label}=not known"),
            format!("{chinese_label}=不知道"),
        ),
    }
}

/// Render the `usage_status` JSON object produced by the usage service as
/// bilingual text lines, one row per configured pool. Timestamps are shown in
/// `zone` so every instant stays unambiguous (UTC or the zone offset shown).
pub fn digest_rows_text(
    status: &wefton_foundation::core_error::JsonValue,
    zone: &crate::present::DisplayZone,
) -> String {
    digest_rows_text_with(status, &|instant| format_usage_instant(instant, zone))
}

/// Resolve the offset at each displayed instant. A reset can occur on
/// the other side of a daylight saving transition from the reading.
pub fn digest_rows_text_with(
    status: &wefton_foundation::core_error::JsonValue,
    render: &dyn Fn(std::time::SystemTime) -> String,
) -> String {
    use wefton_foundation::core_error::JsonValue;
    let JsonValue::Object(map) = status else {
        return "Usage status unavailable / 用量狀態無法取得 (reason: usage_status_unavailable)\n"
            .to_string();
    };
    let mut lines = Vec::new();
    let (checked_en, checked_zh) = match json_text_field(map, "checked_at") {
        Some(text) => zoned_or_raw(text, render),
        None => ("not known".to_string(), "不知道".to_string()),
    };
    lines.push(format!(
        "Usage status checked at {checked_en} (reason: usage_status_ready) / 用量狀態檢查於 {checked_zh}（原因：usage_status_ready）"
    ));
    let rows = match map.get("rows") {
        Some(JsonValue::Array(rows)) if !rows.is_empty() => rows,
        _ => {
            lines.push(
                "no configured pools / 沒有已設定的配額池 (reason: usage_pools_not_configured)"
                    .to_string(),
            );
            return format!("{}\n", lines.join("\n"));
        }
    };
    let mut seen_reasons = std::collections::BTreeSet::new();
    for row in rows {
        let JsonValue::Object(row) = row else {
            continue;
        };
        use wefton_contracts::outside_text::OutsideText;
        let runtime = clean_field(
            OutsideText::new(json_text_field(row, "runtime").unwrap_or("not known")),
            200,
        );
        if row.get("no_limit") == Some(&wefton_foundation::core_error::JsonValue::Bool(true)) {
            lines.push(format!(
                "{runtime}: no limit (reason: usage_no_limit) / {runtime}：沒有限制（原因：usage_no_limit）"
            ));
            continue;
        }
        let pool = clean_field(
            OutsideText::new(json_text_field(row, "pool").unwrap_or("not known")),
            200,
        );
        if json_text_field(row, "mode") == Some("uncapped") {
            lines.push(format!(
                "{runtime} {pool}: usage unreadable, work continues without a daily turn cap / {runtime} {pool}：讀不到用量，工作照常進行，沒有每日回合上限"
            ));
        }
        let window = clean_field(
            OutsideText::new(json_text_field(row, "window").unwrap_or("not known")),
            200,
        );
        let (used_en, used_zh) = percent_text(json_number(row.get("used_percent")));
        let (remaining_en, remaining_zh) = percent_text(json_number(row.get("remaining_percent")));
        let (reset_en, reset_zh) = match json_text_field(row, "reset_at_utc") {
            Some(text) => zoned_or_raw(text, render),
            None => ("not known".to_string(), "不知道".to_string()),
        };
        let (measured_en, measured_zh) = match json_text_field(row, "measured_at") {
            Some(text) => zoned_or_raw(text, render),
            None => ("not known".to_string(), "不知道".to_string()),
        };
        let (selected_en, selected_zh) = match json_text_field(row, "selected_at") {
            Some(at) => {
                let (en, zh) = zoned_or_raw(at, render);
                (format!(" selected={en}"), format!(" 選用時間={zh}"))
            }
            None => (String::new(), String::new()),
        };
        let cache_age = json_number(row.get("cache_age_secs"));
        let cache_en = cache_age
            .map(|secs| format!(" cache age: {}s", secs as u64))
            .unwrap_or_default();
        let cache_zh = cache_age
            .map(|secs| format!(" 快取年齡：{} 秒", secs as u64))
            .unwrap_or_default();
        let unknown_field = matches!(row.get("used_percent"), None | Some(JsonValue::Null))
            || matches!(row.get("remaining_percent"), None | Some(JsonValue::Null))
            || json_text_field(row, "reset_at_utc").is_none();
        let reason = clean_field(
            OutsideText::new(json_text_field(row, "reason").unwrap_or(if unknown_field {
                "usage_field_not_known"
            } else {
                ""
            })),
            200,
        );
        let reason_en = if reason.is_empty() {
            String::new()
        } else {
            format!(" (reason: {reason})")
        };
        let reason_zh = if reason.is_empty() {
            String::new()
        } else {
            format!("（原因：{reason}）")
        };
        let (turns_en, turns_zh) = count_segment(
            json_count(row.get("turns")),
            json_text_field(row, "turns_reason"),
            "turns",
            "回合",
            &mut seen_reasons,
        );
        let (input_en, input_zh) = count_segment(
            json_count(row.get("input_tokens")),
            json_text_field(row, "input_tokens_reason"),
            "input_tokens",
            "輸入詞元",
            &mut seen_reasons,
        );
        let (output_en, output_zh) = count_segment(
            json_count(row.get("output_tokens")),
            json_text_field(row, "output_tokens_reason"),
            "output_tokens",
            "輸出詞元",
            &mut seen_reasons,
        );
        let (total_en, total_zh) = count_segment(
            json_count(row.get("total_tokens")),
            json_text_field(row, "total_tokens_reason"),
            "total_tokens",
            "總詞元",
            &mut seen_reasons,
        );
        let (line_en, line_zh) = match json_number(row.get("line_used_percent")) {
            Some(value) => (format!("{value:.1}% used"), format!("已用 {value:.1}%")),
            None if json_text_field(row, "line") == Some("weekly_even_pace_plus_10") => (
                "weekly pace + 10 points".into(),
                "每週平均進度加 10 個百分點".into(),
            ),
            None if json_text_field(row, "line") == Some("exhaustion") => {
                ("exhaustion".into(), "配額用盡".into())
            }
            None => ("unknown".into(), "未知".into()),
        };
        let (held_en, held_zh) = if row.get("held") == Some(&JsonValue::Bool(true)) {
            match json_text_field(row, "hold_until") {
                Some(at) => {
                    let at = clean_field(OutsideText::new(at), 200);
                    (format!("held until {at}"), format!("暫停至 {at}"))
                }
                None => ("held".to_owned(), "暫停".to_owned()),
            }
        } else {
            ("active".to_owned(), "未暫停".to_owned())
        };
        let age = json_number(row.get("age_secs")).map(|secs| format!("{}s", secs as u64));
        let age_en = age.as_deref().unwrap_or("unknown");
        let age_zh = age.as_deref().unwrap_or("未知");
        let (source_en, source_zh) = if json_text_field(row, "model_family") == Some("Gemini") {
            (
                " until it is read, only Antigravity's own quota errors of its Gemini models hold",
                " 讀到用量之前，只依 Antigravity 自己回報的 Gemini 模型配額錯誤暫停",
            )
        } else if reason == "usage_error_text_only" {
            (" CLI quota errors only", " 僅依命令列配額錯誤判斷")
        } else {
            ("", "")
        };
        let (payg_en, payg_zh) = match json_text_field(row, "pay_as_you_go") {
            Some(mode) => {
                let cents = json_number(row.get("pay_as_you_go_used_cents")).map(|n| n as u64);
                let spent = match cents {
                    Some(c) if c > 0 => format!(" (${:.2})", (c as f64) / 100.0),
                    _ => String::new(),
                };
                (
                    format!(" pay_as_you_go={mode}{spent}"),
                    format!(" 用多少付多少={mode}{spent}"),
                )
            }
            None => (String::new(), String::new()),
        };
        lines.push(format!(
            "{runtime} pool={pool} window={window} used={used_en} remaining={remaining_en} reset={reset_en} measured={measured_en}{selected_en}{cache_en}{payg_en} age={age_en} line={line_en} state={held_en}{source_en} {turns_en} {input_en} {output_en} {total_en}{reason_en} / {runtime} 配額池={pool} 窗口={window} 已用={used_zh} 剩餘={remaining_zh} 重設={reset_zh} 量測={measured_zh}{selected_zh}{cache_zh}{payg_zh} 讀值時間差={age_zh} 門檻={line_zh} 狀態={held_zh}{source_zh} {turns_zh} {input_zh} {output_zh} {total_zh}{reason_zh}"
        ));
        // Why a held pool waits and what ends it; once for all its windows.
        if let Some(hint) = json_text_field(row, "hint") {
            let clean = clean_field(OutsideText::new(hint), 2048);
            let line = format!("  {clean}");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    format!("{}\n", lines.join("\n"))
}

#[test]
fn g36_unknown_line_is_distinct_from_explicit_exhaustion() {
    use wefton_foundation::core_error::JsonValue;
    let status = JsonValue::Object(
        [(
            "rows".into(),
            JsonValue::Array(vec![
                JsonValue::Object(Default::default()),
                JsonValue::Object([("line".into(), JsonValue::String("exhaustion".into()))].into()),
            ]),
        )]
        .into(),
    );
    let zone = DisplayZone {
        name: "UTC".into(),
        source: ZoneSource::UtcFallback,
        offset_minutes: None,
    };
    let text = digest_rows_text(&status, &zone);
    let mut rows = text.lines().skip(1);
    let unknown = rows.next().unwrap();
    assert!(
        unknown.contains("line=unknown") && unknown.contains("門檻=未知"),
        "{unknown}"
    );
    let unlimited_status = JsonValue::Object(
        [(
            "rows".into(),
            JsonValue::Array(vec![JsonValue::Object(
                [
                    ("runtime".into(), JsonValue::String("github.copilot".into())),
                    ("no_limit".into(), JsonValue::Bool(true)),
                ]
                .into(),
            )]),
        )]
        .into(),
    );
    let unlimited = digest_rows_text(&unlimited_status, &zone);
    let line = unlimited.lines().nth(1).unwrap();
    assert!(
        line.contains("no limit") && line.contains("沒有限制"),
        "{line}"
    );
    let exhaustion = rows.next().unwrap();
    assert!(exhaustion.contains("line=exhaustion") && exhaustion.contains("門檻=配額用盡"));
}

#[test]
fn b338_digest_rows_text_escapes_vendor_control_chars_and_newlines() {
    use wefton_foundation::core_error::JsonValue;
    let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
    let status = JsonValue::Object(
        [(
            "rows".into(),
            JsonValue::Array(vec![JsonValue::Object(
                [
                    ("runtime".into(), JsonValue::String("google.agy".into())),
                    ("pool".into(), JsonValue::String("pool\u{001b}[2J".into())),
                    ("window".into(), JsonValue::String("weekly\nFORGED".into())),
                    (
                        "hint".into(),
                        JsonValue::String(format!("on\nFORGED token={secret}")),
                    ),
                ]
                .into(),
            )]),
        )]
        .into(),
    );
    let zone = DisplayZone {
        name: "UTC".into(),
        source: ZoneSource::UtcFallback,
        offset_minutes: None,
    };
    let text = digest_rows_text(&status, &zone);
    assert!(!text.contains('\x1b'), "B338: raw ESC in status: {text:?}");
    assert!(
        !text.contains("\nFORGED"),
        "B338: forged newline in status: {text:?}"
    );
    assert!(!text.contains(secret), "B338: secret in status: {text:?}");
}
