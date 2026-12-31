//! The answers of the programs that are asked between turns, read strictly:
//! every field has its type, and what cannot be read is said to be unreadable
//! instead of being taken for something.
use crate::read_parse::{ParsedWindow, SourceFamily, parse_iso_ms, time_of_ms};
use crate::token_interval::{finite, parse_json, text_of};
use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

type Object = BTreeMap<String, JsonValue>;

/// A pool of an answer that could not be read, and the field that was why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub pool: Option<String>,
    pub field: String,
}

/// Whether a `payAsYouGo.mode` value means billing beyond the plan is on.
/// Only an explicit `on`, or wefton's own `overage` token for Copilot
/// (overage allowed past the plan), counts. The vendors' cap settings
/// (`unlimited` = no monthly cap set, `capped` = a cap is set) and
/// anything else say nothing about whether paid extra use is switched
/// on, so they never warn and never stop a turn.
pub fn pay_as_you_go_is_on(mode: &str) -> bool {
    matches!(mode.trim().to_ascii_lowercase().as_str(), "on" | "overage")
}

/// What `usage` says for Grok's `payAsYouGo.mode: "unlimited"`: only
/// that no monthly cap was set, never a warning.
pub const GROK_NO_MONTHLY_CAP_EN: &str = "Grok reports no monthly cap for extra use; it applies only to credit that you have bought (balance: not reported by the program)";
/// The same, in Traditional Chinese.
pub const GROK_NO_MONTHLY_CAP_ZH: &str =
    "Grok 回報未設定額外用量的每月上限；僅適用於你已購買的額度（程式未回報餘額）";

/// Whether a stored pay-as-you-go mode is Grok's "no monthly cap" setting.
pub fn grok_reports_no_monthly_cap(runtime: &str, mode: &str) -> bool {
    runtime == "xai.grok" && mode.trim().eq_ignore_ascii_case("unlimited")
}

/// An answer that was accepted: the whole of what the account has now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Answer {
    pub rows: Vec<ParsedWindow>,
    pub unreadable: Vec<Unread>,
    /// The mode in which work beyond the plan is billed, `off` for none.
    pub billing: Option<String>,
    /// Cents already billed under pay-as-you-go, when reported.
    pub used_cents: Option<u64>,
    /// The account holds no limited pool at all (Copilot's unlimited
    /// entitlement): its own answer, shown as "no limit", never a
    /// failure and never holding a seat.
    pub unlimited: bool,
}

/// A text that came from outside, as it may be stored and shown: secrets out,
/// nothing that breaks a line or drives a terminal (shown as `\x1b` etc.), and
/// cut with `... N more` past 200 characters.
pub fn outside_text(value: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_contracts::outside_text::OutsideText::new(value).plain_for_person(
        &held,
        wefton_contracts::outside_text::PersonStyle::OneLine,
        200,
    )
}

fn shown(value: Option<&JsonValue>) -> Option<String> {
    text_of(value)
        .map(outside_text)
        .filter(|text| !text.trim().is_empty())
}

fn object(value: Option<&JsonValue>) -> Option<&Object> {
    match value {
        Some(JsonValue::Object(map)) => Some(map),
        _ => None,
    }
}

fn flag(value: Option<&JsonValue>) -> Option<bool> {
    match value {
        Some(JsonValue::Bool(flag)) => Some(*flag),
        _ => None,
    }
}

fn number_to(value: Option<&JsonValue>, most: f64) -> Option<f64> {
    finite(value).filter(|number| (0.0..=most).contains(number))
}

fn cents(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(cents)) => Some(*cents),
        JsonValue::Number(JsonNumber::Signed(cents)) => u64::try_from(*cents).ok(),
        JsonValue::Number(JsonNumber::Float(cents))
            if cents.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(cents) =>
        {
            Some(*cents as u64)
        }
        _ => None,
    }
}

fn instant(value: Option<&JsonValue>) -> Option<SystemTime> {
    let text = text_of(value)?;
    parse_iso_ms(text)
        .or_else(|| parse_iso_ms(&format!("{text}Z")))
        .and_then(time_of_ms)
}

/// A row from the percent that REMAINS, kept as given. A remainder that is not
/// nought never reads as used up.
fn row(
    family: &SourceFamily,
    pool: &str,
    window: &str,
    remaining: f64,
    resets_at: SystemTime,
) -> ParsedWindow {
    let mut used = 100.0 - remaining;
    if remaining > 0.0 && used >= 100.0 {
        used = 100.0_f64.next_down();
    }
    ParsedWindow {
        runtime: family.runtime.clone(),
        pool: pool.to_string(),
        window: window.to_string(),
        remaining_percent: remaining,
        used_percent: used,
        resets_at,
        limited: None,
        experimental: false,
        model_scope: None,
    }
}

fn unreadable_field(field: &str) -> String {
    format!("not_readable:{field}")
}

/// The answer, or the code of why there is none.
pub fn read_answer(family: &SourceFamily, text: &str) -> Result<Answer, String> {
    if text.trim().is_empty() {
        return Err("no_data".into());
    }
    match family.runtime.as_str() {
        "xai.grok" => grok(family, text),
        "google.agy" => antigravity(family, text),
        "github.copilot" => copilot(family, text),
        _ => Err("not_readable_by_this_version".into()),
    }
}

fn grok(family: &SourceFamily, text: &str) -> Result<Answer, String> {
    if text.contains("Usage limits are managed by your team.") {
        return Err("managed_by_team".into());
    }
    let root = parse_json(text);
    let root = object(root.as_ref()).ok_or("parse_failure")?;
    // A figure that may be incomplete is not shown as one.
    if !matches!(root.get("partialFailure"), None | Some(JsonValue::Null)) {
        return Err("partial_failure".into());
    }
    if !matches!(text_of(root.get("status")), Some("ok" | "active")) {
        return Err("status_not_ok".into());
    }
    let billing = object(root.get("payAsYouGo"));
    let read = || -> Result<ParsedWindow, &'static str> {
        shown(root.get("plan")).ok_or("plan")?;
        let period = shown(root.get("period")).ok_or("period")?;
        let used = number_to(root.get("usedPercent"), 100.0).ok_or("usedPercent")?;
        let reset = instant(root.get("resetsAt")).ok_or("resetsAt")?;
        let mut window = row(family, "default", &period, 100.0 - used, reset);
        window.used_percent = used;
        Ok(window)
    };
    Ok(match read() {
        Ok(window) => Answer {
            rows: vec![window],
            unreadable: Vec::new(),
            billing: billing.and_then(|billing| shown(billing.get("mode"))),
            used_cents: billing
                .and_then(|billing| billing.get("usedCents"))
                .and_then(cents),
            unlimited: false,
        },
        Err(field) => Answer {
            unreadable: vec![Unread {
                pool: Some("default".into()),
                field: field.into(),
            }],
            ..Answer::default()
        },
    })
}

/// The part the ids of a group's limits share: `gemini` of `gemini-weekly` and
/// `gemini-5h`.
fn group_of_ids(buckets: &[JsonValue]) -> Option<String> {
    buckets.iter().find_map(|bucket| {
        let id = shown(object(Some(bucket))?.get("id"))?;
        let (group, _) = id.rsplit_once('-')?;
        (!group.is_empty()).then(|| group.to_string())
    })
}

fn antigravity(family: &SourceFamily, text: &str) -> Result<Answer, String> {
    let root = parse_json(text);
    let root = object(root.as_ref()).ok_or("parse_failure")?;
    if text_of(root.get("status")) != Some("SUCCESS") {
        return Err("status_not_ok".into());
    }
    let groups = object(root.get("command"))
        .and_then(|command| object(command.get("data")))
        .and_then(|data| data.get("groups"));
    let Some(JsonValue::Array(groups)) = groups else {
        return Err(unreadable_field("groups"));
    };
    if groups.is_empty() {
        return Err(unreadable_field("groups"));
    }
    let mut answer = Answer::default();
    for group in groups {
        let group = object(Some(group));
        let buckets = match group.and_then(|group| group.get("buckets")) {
            Some(JsonValue::Array(buckets)) => Some(buckets),
            _ => None,
        };
        // The models after the colon: what a turn's model is compared with.
        let models = group
            .and_then(|group| text_of(group.get("description")))
            .and_then(|said| said.split_once(':'))
            .map(|(_, list)| {
                list.split(',')
                    .map(|name| outside_text(name.trim()).replace('|', " "))
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .filter(|list| !list.is_empty());
        // Known by the stable ids of its limits, without them by its models;
        // never by its name, which is a text that may be reworded.
        let pool = buckets
            .and_then(|buckets| group_of_ids(buckets))
            .or_else(|| models.clone());
        let read = || -> Result<Vec<ParsedWindow>, &'static str> {
            let models = models.clone().ok_or("description")?;
            let pool = pool.as_deref().ok_or("buckets.id")?;
            let buckets = buckets.ok_or("buckets")?;
            if buckets.is_empty() {
                return Err("buckets");
            }
            let mut rows = Vec::new();
            for bucket in buckets {
                let bucket = object(Some(bucket)).ok_or("buckets")?;
                match bucket.get("disabled") {
                    None => {}
                    // Does not count now.
                    Some(JsonValue::Bool(true)) => continue,
                    Some(JsonValue::Bool(false)) => {}
                    Some(_) => return Err("disabled"),
                }
                let window = match text_of(bucket.get("window")) {
                    Some("weekly") => "weekly",
                    Some("5h") => "five_hour",
                    _ => return Err("window"),
                };
                let remaining =
                    number_to(bucket.get("remaining_fraction"), 1.0).ok_or("remaining_fraction")?;
                let reset = instant(bucket.get("reset_time")).ok_or("reset_time")?;
                let mut limit = row(family, pool, window, remaining * 100.0, reset);
                limit.model_scope = Some(models.clone());
                rows.push(limit);
            }
            Ok(rows)
        };
        match read() {
            Ok(rows) => answer.rows.extend(rows),
            Err(field) => answer.unreadable.push(Unread {
                pool: pool.clone(),
                field: field.into(),
            }),
        }
    }
    Ok(answer)
}

/// The JSON messages of a `Content-Length` framed answer.
fn framed(text: &str) -> impl Iterator<Item = JsonValue> {
    text.split("Content-Length:").filter_map(|frame| {
        let (length, rest) = frame.split_once("\r\n\r\n")?;
        let length: usize = length.trim().parse().ok()?;
        parse_json(rest.get(..length)?)
    })
}

/// Copilot's `account.getQuota`. The protocol is that of its SDK and is not
/// written down for the program, so anything but the version it was read from
/// is not readable by this version.
fn copilot(family: &SourceFamily, text: &str) -> Result<Answer, String> {
    let unreadable = || "not_readable_by_this_version".to_string();
    let result = |id: u64| {
        framed(text).find_map(|message| {
            let message = object(Some(&message))?;
            if message.get("id") != Some(&JsonValue::Number(JsonNumber::Unsigned(id))) {
                return None;
            }
            object(message.get("result")).cloned()
        })
    };
    let version = result(1).and_then(|ping| finite(ping.get("protocolVersion")));
    if version.map(|version| version.to_string()) != family.version {
        return Err(unreadable());
    }
    let answer = result(2).ok_or_else(unreadable)?;
    let quota = object(answer.get("quotaSnapshots"))
        .and_then(|snapshots| object(snapshots.get("premium_interactions")))
        .ok_or_else(unreadable)?;
    let pool = "premium requests";
    let billing = flag(quota.get("overageAllowedWithExhaustedQuota"))
        .map(|paid| if paid { "overage" } else { "off" }.to_owned());
    let read = || -> Result<Answer, &'static str> {
        if flag(quota.get("isUnlimitedEntitlement")).ok_or("isUnlimitedEntitlement")? {
            // Holds nothing, and takes the place of what was there.
            return Ok(Answer {
                billing: Some("off".into()),
                unlimited: true,
                ..Answer::default()
            });
        }
        let remaining =
            number_to(quota.get("remainingPercentage"), 100.0).ok_or("remainingPercentage")?;
        let reset = instant(quota.get("resetDate")).ok_or("resetDate")?;
        Ok(Answer {
            rows: vec![row(family, pool, "monthly", remaining, reset)],
            unreadable: Vec::new(),
            billing,
            used_cents: None,
            unlimited: false,
        })
    };
    Ok(read().unwrap_or_else(|field| Answer {
        unreadable: vec![Unread {
            pool: Some(pool.into()),
            field: field.into(),
        }],
        ..Answer::default()
    }))
}

/// Why a source that is asked between turns told nothing, in both languages.
pub fn failure_text(runtime: &str, code: &str) -> (&'static str, &'static str) {
    let has = |part: &str| code.contains(part);
    if has("not_signed_in") {
        return match runtime {
            "xai.grok" => (
                "not signed in; run `wefton login grok`",
                "尚未登入；請執行 `wefton login grok`",
            ),
            "google.agy" => (
                "not signed in; run `wefton login agy`",
                "尚未登入；請執行 `wefton login agy`",
            ),
            "github.copilot" => (
                "not signed in; run `wefton login copilot`",
                "尚未登入；請執行 `wefton login copilot`",
            ),
            _ => ("not signed in", "尚未登入"),
        };
    }
    if has("executable_missing") {
        (
            "its program is missing; reinstall it, then read again",
            "找不到它的程式；請重新安裝後再讀取",
        )
    } else if has("unverified") {
        (
            "its program is not installed or not verified",
            "它的程式尚未安裝或未經驗證",
        )
    } else if has("service_too_old") {
        (
            "Grok's background service cannot report usage yet; update Grok",
            "Grok 的背景服務還不能回報用量；請更新 Grok",
        )
    } else if has("route_cannot_show") {
        (
            "`grok usage` cannot show the plan's usage here; run /usage inside Grok",
            "此處 `grok usage` 無法顯示方案用量；請在 Grok 內執行 /usage",
        )
    } else if has("managed_by_team") {
        (
            "usage limits are managed by your team",
            "用量上限由你的團隊管理",
        )
    } else if has("partial_failure") {
        ("it answered only in part", "它只回覆了部分資料")
    } else if has("not_readable") {
        (
            "its answer is not readable by this version; work goes on",
            "目前版本讀不懂它的回覆；工作照常進行",
        )
    } else if has("parse_failure") {
        (
            "its answer is not in a form this version knows; work goes on",
            "它的回覆格式是目前版本不懂的；工作照常進行",
        )
    } else if has("timeout") || has("timed_out") {
        ("it did not answer in time", "它未在時限內回覆")
    } else {
        (
            "its usage could not be read; work goes on",
            "讀不到它的用量；工作照常進行",
        )
    }
}

#[cfg(test)]
#[path = "answers_tests.rs"]
mod tests;
