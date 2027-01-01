//! Literal diagnostics from the vendor's own program.
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::turn_contract::FailureClass;

/// Max trailing lines inspected when scanning vendor error-channel output.
const MAX_DIAG_LINES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    StartupStdout,
    StartupStderr,
    ErrorEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub class: FailureClass,
    pub reset_at: Option<SystemTime>,
}

pub(crate) fn startup_prose(vendor: &str) -> bool {
    matches!(
        vendor,
        "pi.pi" | "meta.muse" | "xai.grok" | "github.copilot"
    )
}

pub(crate) fn class(vendor: &str, channel: Channel, text: &str) -> Option<FailureClass> {
    diagnostic_at(vendor, channel, text, SystemTime::now()).map(|diag| diag.class)
}

pub(crate) fn diagnostic_at(
    vendor: &str,
    channel: Channel,
    text: &str,
    now: SystemTime,
) -> Option<Diagnostic> {
    use Channel::{ErrorEvent, StartupStderr, StartupStdout};
    if let Some(line) = text.lines().next() {
        let auth = match (vendor, channel) {
            // pi prints prose here even under --mode json. Its first line is
            // also followed by the login instructions and documentation paths.
            ("pi.pi", StartupStdout) => line == "No API key found for the selected model.",
            ("github.copilot", StartupStderr) => {
                line == "Error: No authentication information found."
            }
            ("xai.grok", ErrorEvent) => {
                line == "Not signed in. To authenticate without a browser, run:"
            }
            ("meta.muse", StartupStderr | StartupStdout) => {
                line == "muse usage: not logged in: run `muse login` first"
                    || muse_config_path(line)
            }
            // Codex reports its missing sign-in in three sentences, seen
            // literally in codex 0.163.0.
            // The join between the report and the `codex login` advice
            // is uncertain, so each distinctive part matches alone.
            ("openai.codex", StartupStderr | StartupStdout) => codex_signed_out_line(line),
            _ => false,
        };
        if auth {
            return Some(Diagnostic {
                class: FailureClass::AuthFailed,
                reset_at: None,
            });
        }
    }
    // The caller supplies stderr only for a failed turn without an answer,
    // or the message from a typed vendor error record.
    let known = match (vendor, channel) {
        ("xai.grok", StartupStderr | ErrorEvent) => text
            .lines()
            .rev()
            .take(MAX_DIAG_LINES)
            .find(|line| {
                line.contains("Weekly usage limit reached.") && line.contains("Buy credits")
            })
            .map(|_| Diagnostic {
                class: FailureClass::QuotaExhausted,
                reset_at: None,
            }),
        ("github.copilot", StartupStderr) => text
            .lines()
            .next()
            .filter(|line| {
                line.starts_with("You have exceeded your monthly quota (Request ID: ")
                    && line.ends_with(')')
            })
            .map(|_| Diagnostic {
                class: FailureClass::QuotaExhausted,
                reset_at: None,
            }),
        ("meta.muse", StartupStderr | StartupStdout | ErrorEvent) => {
            text.lines().rev().take(MAX_DIAG_LINES).find_map(|raw| {
                let line = raw.trim();
                muse_quota_exhausted(line).then(|| Diagnostic {
                    class: FailureClass::QuotaExhausted,
                    reset_at: parse_reset(line, now),
                })
            })
        }
        ("google.agy", StartupStderr | StartupStdout | ErrorEvent) => {
            text.lines().rev().take(MAX_DIAG_LINES).find_map(|raw| {
                let line = raw.trim();
                agy_signed_out(line)
                    .map(|()| Diagnostic {
                        class: FailureClass::AuthFailed,
                        reset_at: None,
                    })
                    .or_else(|| agy_quota_exhausted(line, now))
            })
        }
        _ => None,
    };
    known.or_else(|| {
        (channel == ErrorEvent)
            .then(|| {
                let value = serde_json::from_str(text).ok()?;
                structured_error(vendor, &value, now).map(|(diagnostic, _)| diagnostic)
            })
            .flatten()
    })
}

/// Codex's three signed-out sentences (codex 0.163.0 binary strings).
/// Mirrored in `isolation_backends::codex_renew::is_signed_out`
/// (change both).
pub(crate) fn codex_signed_out_line(line: &str) -> bool {
    line.contains("no Codex credentials were found")
        || line.contains("credentials are incomplete")
        || (line.contains("re-run") && line.contains("codex login"))
}

/// Antigravity's signed-out report (1.5.30 binary strings): the
/// sentence bare on a line, or the `UNAUTHENTICATED` status in an
/// `AGY_ERROR` envelope.
fn agy_signed_out(line: &str) -> Option<()> {
    if let Some(json) = line.strip_prefix("AGY_ERROR:") {
        let value: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
        let status = value.get("status").and_then(|status| status.as_str());
        let short = value
            .get("short_error")
            .and_then(|short| short.as_str())
            .unwrap_or("");
        if status == Some("UNAUTHENTICATED") || short.contains("not logged into Antigravity") {
            return Some(());
        }
        return None;
    }
    line.contains("not logged into Antigravity").then_some(())
}

/// Real Meta Muse 1.4.x/1.5.x exhaustion lines (REPORT-QUOTALIVE F11):
/// - `run ended with Failed: API error 429 [request_id=...]: Subscription quota exhausted. Your usage window resets at 2026-12-28T00:00:00Z. (rate_limit_error)`
/// - `agent loop failed: model failed: API error 429 [request_id=...]: Subscription quota exhausted. Your usage window resets at ...`
fn muse_quota_exhausted(line: &str) -> bool {
    // Logs and failed terminal text can quote a previous diagnostic.
    // Only a vendor error at the start of the line can pause the account.
    let message = line
        .strip_prefix("run ended with Failed: ")
        .or_else(|| line.strip_prefix("agent loop failed: model failed: "))
        .unwrap_or(line);
    let Some(rest) = message.strip_prefix("API error 429") else {
        return false;
    };
    let rest = if let Some(request) = rest.strip_prefix(" [request_id=") {
        let Some((_, after)) = request.split_once(']') else {
            return false;
        };
        after
    } else {
        rest
    };
    rest.strip_prefix(": Subscription quota exhausted")
        .is_some_and(|tail| tail.is_empty() || tail.starts_with(['.', ' ']))
}

/// Real Google Antigravity exhaustion lines (g20-sec-eng.log, g34-eng.log):
/// - `error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.`
/// - `error: Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 109h53m42s.`
/// - `AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached. ... Resets in 17h22m18s.","status":"RESOURCE_EXHAUSTED","error_code":429,...}`
fn agy_quota_exhausted(line: &str, now: SystemTime) -> Option<Diagnostic> {
    if let Some(json) = line.strip_prefix("AGY_ERROR:") {
        let value: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
        return structured_error("google.agy", &value, now).map(|(diagnostic, _)| diagnostic);
    }
    if (line.contains("Individual quota reached") || line.contains("Third-party quota reached"))
        && (line.contains("Resets in ") || line.contains("upgrade your subscription"))
    {
        return Some(Diagnostic {
            class: FailureClass::QuotaExhausted,
            reset_at: parse_reset(line, now),
        });
    }
    None
}

/// Called only on the vendor protocol's error object, never on message chunks
/// or tool results. The nested data can provide both the kind and the deadline.
pub(crate) fn structured_error<'a>(
    vendor: &str,
    error: &'a Value,
    now: SystemTime,
) -> Option<(Diagnostic, &'a str)> {
    let data = &error["data"];
    let words = [data, error]
        .into_iter()
        .flat_map(|fields| {
            ["short_error", "additionalDetails", "message", "response"].map(|key| &fields[key])
        })
        .find_map(Value::as_str)
        .unwrap_or("");
    let typed_quota = (vendor == "xai.grok" && data["failure"] == "usage_pricing_required")
        || (vendor == "github.copilot"
            && data["errorType"] == "quota"
            && data["errorCode"] == "quota_exceeded"
            && data["statusCode"] == 402);
    let codex_info = &error["codexErrorInfo"];
    let codex_http = [
        "httpConnectionFailed",
        "responseStreamConnectionFailed",
        "responseStreamDisconnected",
        "responseTooManyFailedAttempts",
    ]
    .into_iter()
    .map(|key| &codex_info[key]);
    let limit = [error, data].into_iter().chain(codex_http).any(|fields| {
        [
            "code",
            "error_code",
            "statusCode",
            "httpStatusCode",
            "status",
            "errorCode",
            "errorType",
            "type",
            "codexErrorInfo",
        ]
        .into_iter()
        .any(|key| {
            let field = &fields[key];
            matches!(field.as_i64(), Some(402 | 429))
                || field.as_str().is_some_and(|code| {
                    matches!(
                        code.to_ascii_lowercase().as_str(),
                        "402"
                            | "429"
                            | "resource_exhausted"
                            | "rate_limit_error"
                            | "ratelimitexceeded"
                            | "rate_limit_exceeded"
                            | "insufficient_quota"
                            | "usagelimitexceeded"
                            | "quota_exceeded"
                            | "rate_limit"
                            | "usage_limit_exceeded"
                    )
                })
        })
    });
    if !typed_quota && !limit {
        return None;
    }
    let reset_at = [data, error].into_iter().find_map(|fields| {
        ["resetsAt", "resetAt", "resets_at", "reset_at"]
            .into_iter()
            .find_map(|key| field_reset(&fields[key]))
            .or_else(|| {
                ["retry_after_ms", "retryAfterMs"]
                    .into_iter()
                    .find_map(|key| fields[key].as_u64().filter(|ms| *ms > 0))
                    .and_then(|ms| now.checked_add(Duration::from_millis(ms)))
            })
            .or_else(|| {
                ["Retry-After", "retry_after", "retryAfter"]
                    .into_iter()
                    .find_map(|key| {
                        let value = &fields[key];
                        value.as_u64().or_else(|| value.as_str()?.parse().ok())
                    })
                    .filter(|secs| *secs > 0)
                    .and_then(|secs| now.checked_add(Duration::from_secs(secs)))
            })
    });
    let reset_at = reset_at.or_else(|| {
        // Grok's rounded prose establishes exhaustion. Its usage endpoint
        // supplies the exact end of the weekly window.
        (!typed_quota || vendor != "xai.grok")
            .then(|| parse_reset(words, now))
            .flatten()
    });
    if typed_quota
        || (vendor == "google.agy"
            && words.contains("Individual quota reached")
            && reset_at.is_none())
    {
        return Some((
            Diagnostic {
                class: FailureClass::QuotaExhausted,
                reset_at,
            },
            words,
        ));
    }
    timed_limit(reset_at?, now).map(|diagnostic| (diagnostic, words))
}

fn field_reset(value: &Value) -> Option<SystemTime> {
    match value {
        Value::String(text) => iso_reset(text)
            .or_else(|| UNIX_EPOCH.checked_add(Duration::from_secs(text.parse().ok()?))),
        Value::Number(number) => UNIX_EPOCH.checked_add(Duration::from_secs(number.as_u64()?)),
        _ => None,
    }
}

fn iso_reset(text: &str) -> Option<SystemTime> {
    use wefton_foundation::runtime_time::parse_iso_time;
    if text.ends_with('Z') {
        return parse_iso_time(text);
    }
    let (date, clock) = text.split_once('T')?;
    let index = clock.find(['+', '-'])?;
    let (clock, zone) = clock.split_at(index);
    let (hour, minute) = zone.get(1..)?.split_once(':')?;
    let hour: u64 = hour.parse().ok()?;
    let minute: u64 = minute.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    let offset = Duration::from_secs(hour * 3600 + minute * 60);
    let local = parse_iso_time(&format!("{date}T{clock}Z"))?;
    if zone.starts_with('+') {
        local.checked_sub(offset)
    } else {
        local.checked_add(offset)
    }
}

fn timed_limit(reset_at: SystemTime, now: SystemTime) -> Option<Diagnostic> {
    let wait = reset_at.duration_since(now).ok()?;
    if wait.is_zero() {
        return None;
    }
    Some(Diagnostic {
        class: if wait > Duration::from_secs(10 * 60) {
            FailureClass::QuotaExhausted
        } else {
            FailureClass::RateLimited
        },
        reset_at: Some(reset_at),
    })
}

/// Reset syntax in a typed vendor diagnostic. Match a reset/retry marker
/// before reading a number so request IDs and counters are never deadlines.
fn parse_reset(text: &str, now: SystemTime) -> Option<SystemTime> {
    use std::sync::LazyLock;
    static MARKER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r"(?i)(?:resets?(?: in| at| on)?|(?:retry|try again) (?:in|after)|retry-after\s*:|(?:配額|额度)?(?:將於|将于|請在|请在)|重[設置]時間[:：])\s*"
    ).expect("reset markers")
    });
    static WORD_SPAN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^(\d+)\s*(days?\b|hours?\b|minutes?\b|seconds?\b|天|小時|小时|分鐘|分钟|秒)",
        )
        .expect("reset units")
    });
    let end = MARKER.find(text)?.end();
    let tail = &text[end..];
    let token = tail
        .split_whitespace()
        .next()?
        .trim_end_matches(['.', ',', ';', ')']);
    if let Some(time) = iso_reset(token) {
        return Some(time);
    }
    if let Some(parts) = WORD_SPAN.captures(tail) {
        let count: u64 = parts[1].parse().ok()?;
        let unit = match parts[2].to_ascii_lowercase().as_str() {
            "day" | "days" | "天" => 86_400,
            "hour" | "hours" | "小時" | "小时" => 3_600,
            "minute" | "minutes" | "分鐘" | "分钟" => 60,
            _ => 1,
        };
        return after(now, count.checked_mul(unit)?);
    }
    if let Ok(secs) = token.parse::<u64>() {
        return if text[..end].trim_end().ends_with(':') {
            after(now, secs)
        } else {
            UNIX_EPOCH.checked_add(Duration::from_secs(secs))
        };
    }
    compact_span(token)
        .and_then(|span| after(now, span))
        .or_else(|| calendar_reset(tail, now))
}

fn calendar_reset(text: &str, now: SystemTime) -> Option<SystemTime> {
    use std::sync::LazyLock;
    static CLOCK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r"(?i)^(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+(\d{1,2})\s+at\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)(?:\s+(UTC|GMT))?\b"
    ).expect("named reset date")
    });
    let pieces = CLOCK.captures(text)?;
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = months
        .iter()
        .position(|month| pieces[1].eq_ignore_ascii_case(month))?
        + 1;
    let day: u8 = pieces[2].parse().ok()?;
    let mut hour: u8 = pieces[3].parse().ok()?;
    let minute: u8 = pieces
        .get(4)
        .map_or(Some(0), |value| value.as_str().parse().ok())?;
    if !(1..=12).contains(&hour) || !(1..=31).contains(&day) || minute >= 60 {
        return None;
    }
    hour %= 12;
    if pieces[5].eq_ignore_ascii_case("pm") {
        hour += 12;
    }
    let now_sec = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let local = wefton_foundation::local_time::local_date(i64::try_from(now_sec).ok()?);
    let year: u16 = local.split_once('-')?.0.parse().ok()?;
    for year in [year, year.checked_add(1)?] {
        let date = format!("{year:04}-{month:02}-{day:02}");
        let stamp = format!("{date}T{hour:02}:{minute:02}:00Z");
        let wall = wefton_foundation::runtime_time::parse_iso_time(&stamp)?;
        let reset = if pieces.get(6).is_some() {
            wall
        } else {
            let unix = wall.duration_since(UNIX_EPOCH).ok()?.as_secs();
            let local = wefton_foundation::local_time::resolve_wall_clock(unix)?;
            UNIX_EPOCH.checked_add(Duration::from_secs(local))?
        };
        if reset > now {
            return Some(reset);
        }
    }
    None
}

fn after(now: SystemTime, seconds: u64) -> Option<SystemTime> {
    (seconds > 0)
        .then(|| now.checked_add(Duration::from_secs(seconds)))
        .flatten()
}

fn compact_span(token: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut digits = 0;
    for (at, ch) in token.char_indices() {
        if ch.is_ascii_digit() {
            continue;
        }
        let number: u64 = token[digits..at].parse().ok()?;
        let unit = match ch.to_ascii_lowercase() {
            'd' => 86_400,
            'h' => 3_600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        total = total.checked_add(number.checked_mul(unit)?)?;
        digits = at + ch.len_utf8();
    }
    (digits == token.len()).then_some(total)
}

pub(crate) fn apply_limit(
    result: &mut wefton_contracts::turn_contract::TurnResult,
    vendor: &str,
    diagnostic: Diagnostic,
    now: SystemTime,
) {
    result.failure_class = Some(diagnostic.class);
    if let Some(reset) = diagnostic.reset_at {
        match diagnostic.class {
            FailureClass::QuotaExhausted => {
                result
                    .quota_windows
                    .push(wefton_contracts::vendor_fault::QuotaWindowSample {
                        limit_id: vendor.into(),
                        window: "reported".into(),
                        model_scope: None,
                        used_percent: Some(100.0),
                        resets_at: Some(reset),
                        observed_at: now,
                    })
            }
            FailureClass::RateLimited => {
                result.failure_retry_after_ms = reset
                    .duration_since(now)
                    .ok()
                    .and_then(|duration| u64::try_from(duration.as_millis()).ok());
            }
            _ => {}
        }
    }
}

fn muse_config_path(line: &str) -> bool {
    line.strip_prefix(
        "missing meta credentials: run `muse login` or set META_API_KEY, or save credentials at ",
    )
    .and_then(|path| {
        path.strip_suffix("/muse/auth.json")
            .or_else(|| path.strip_suffix(r"\muse\auth.json"))
    })
    .is_some_and(|path| {
        let rooted = path.starts_with('/') || path.as_bytes().get(1..3) == Some(b":\\");
        rooted && path.len() <= 4096 && !path.contains(['"', '\'', '`', '\r', '\n'])
    })
}

#[cfg(target_os = "linux")]
#[path = "vendor_diagnostic/copilot.rs"]
mod copilot;
#[cfg(target_os = "linux")]
pub(crate) use copilot::{CopilotState, CopilotTurn};

#[cfg(not(target_os = "linux"))]
pub(crate) struct CopilotState;
#[cfg(not(target_os = "linux"))]
impl CopilotState {
    pub(crate) fn open(_: &wefton_execution_ports::transport::RuntimeOpenRequest) -> Option<Self> {
        None
    }

    pub(crate) fn begin(&self, _: &str) -> Option<CopilotTurn> {
        None
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) struct CopilotTurn;
#[cfg(not(target_os = "linux"))]
impl CopilotTurn {
    pub(crate) fn finish(self, _: SystemTime) -> Option<(Diagnostic, String)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotahold2_structured_reset_forms_and_missing_deadline() {
        let now = iso_reset("2026-12-28T00:00:00Z").unwrap();
        for (code, words, seconds) in [
            ("429", "Your window resets in 45s.", Some(45)),
            (
                "rateLimitExceeded",
                "Current window resets in 120 seconds.",
                Some(120),
            ),
            ("RESOURCE_EXHAUSTED", "請在 3 小時後重試。", Some(10_800)),
            (
                "rate_limit_error",
                "Queue is full. Try again in 3 days.",
                Some(259_200),
            ),
            (
                "insufficient_quota",
                "Plan resets at 2026-12-28T08:05:00+08:00.",
                Some(300),
            ),
            (
                "usageLimitExceeded",
                "Daily plan resets Dec 30 at 3am UTC.",
                Some(183_600),
            ),
            ("402", "Billing window resets at 1798430400", Some(14_400)),
            (
                "quota_exceeded",
                "Renewal is throttled. Retry-After: 91",
                Some(91),
            ),
            ("429", "Zugriff derzeit gesperrt", None),
            ("429", "下一個時段未定。", None),
            ("429", "", None),
        ] {
            let wire = serde_json::json!({"code": code, "message": words});
            let got =
                structured_error("fixture.vendor", &wire, now).map(|(diagnostic, _)| diagnostic);
            let expected = seconds.map(|seconds| Diagnostic {
                class: if seconds > 600 {
                    FailureClass::QuotaExhausted
                } else {
                    FailureClass::RateLimited
                },
                reset_at: Some(now + Duration::from_secs(seconds)),
            });
            assert_eq!(got, expected, "{wire}");
        }
        let tool_error = serde_json::json!({"code": 1, "message": "subprocess failed", "tool": {
            "code": 429, "message": "ressource quota resets in 3 days"
        }});
        assert_eq!(structured_error("fixture.vendor", &tool_error, now), None);
    }

    #[test]
    fn muse_f11_subscription_quota_exhausted_matches_after_noise() {
        let noise =
            "needs access to create user namespaces\nSSH configuration projection omitted\n";
        let f11 = format!(
            "{noise}run ended with Failed: API error 429 [request_id=dccb9503-1a54-4e36-809d-4ffa13e19824]: Subscription quota exhausted. Your usage window resets at 2026-12-28T00:00:00Z. (rate_limit_error)\n"
        );
        let expected_reset =
            wefton_foundation::runtime_time::parse_iso_time("2026-12-28T00:00:00Z");
        let diag = diagnostic_at("meta.muse", Channel::StartupStderr, &f11, UNIX_EPOCH)
            .expect("muse F11 line matches");
        assert_eq!(diag.class, FailureClass::QuotaExhausted);
        assert_eq!(diag.reset_at, expected_reset);

        let text_form = "agent loop failed: model failed: API error 429 [request_id=abc]: Subscription quota exhausted. Your usage window resets at 2026-12-28T00:00:00Z.";
        let diag2 = diagnostic_at("meta.muse", Channel::StartupStderr, text_form, UNIX_EPOCH)
            .expect("muse exec text form matches");
        assert_eq!(diag2.class, FailureClass::QuotaExhausted);
        assert_eq!(diag2.reset_at, expected_reset);

        let no_time = "run ended with Failed: API error 429 [request_id=abc]: Subscription quota exhausted. (rate_limit_error)";
        let diag3 = diagnostic_at("meta.muse", Channel::StartupStderr, no_time, UNIX_EPOCH)
            .expect("muse line without timestamp matches");
        assert_eq!(diag3.class, FailureClass::QuotaExhausted);
        assert_eq!(diag3.reset_at, None);

        // Unrelated text never triggers quota exhaustion.
        assert_eq!(
            diagnostic_at("meta.muse", Channel::StartupStderr, noise, UNIX_EPOCH),
            None
        );
    }

    #[test]
    fn agy_real_quota_lines_parse_reset_duration() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let agy_json = r#"AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.","status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true,"error_id":"6b870d53-797e-4c05-82c6-eb327a0338af-128"}"#;
        let diag = diagnostic_at("google.agy", Channel::StartupStderr, agy_json, now)
            .expect("agy AGY_ERROR line matches");
        assert_eq!(diag.class, FailureClass::QuotaExhausted);
        assert_eq!(
            diag.reset_at,
            Some(now + Duration::from_secs(17 * 3600 + 22 * 60 + 18))
        );

        let agy_plain = "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h15m12s. (response may be truncated)";
        let diag2 = diagnostic_at("google.agy", Channel::StartupStderr, agy_plain, now)
            .expect("agy plain line matches");
        assert_eq!(diag2.class, FailureClass::QuotaExhausted);
        assert_eq!(
            diag2.reset_at,
            Some(now + Duration::from_secs(3600 + 15 * 60 + 12))
        );
        assert_eq!(parse_reset("Resets in 0s.", now), None);
        assert_eq!(parse_reset("Resets in nope.", now), None);
    }

    #[test]
    fn agy_structured_limit_uses_reset_to_distinguish_rate_from_quota() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        for (span, class) in [
            ("10m", FailureClass::RateLimited),
            ("10m1s", FailureClass::QuotaExhausted),
            ("109h53m42s", FailureClass::QuotaExhausted),
        ] {
            let line = format!(
                r#"AGY_ERROR: {{"status":"RESOURCE_EXHAUSTED","short_error":"Please retry; Resets in {span}."}}"#
            );
            let diagnostic = diagnostic_at("google.agy", Channel::StartupStderr, &line, now)
                .expect("structured limit and reset");
            assert_eq!(diagnostic.class, class, "{span}");
            assert!(diagnostic.reset_at.is_some());
        }
        let no_code = "Please retry; Resets in 109h53m42s.";
        assert_eq!(
            diagnostic_at("google.agy", Channel::StartupStderr, no_code, now),
            None
        );
        let no_time =
            r#"AGY_ERROR: {"status":"RESOURCE_EXHAUSTED","short_error":"Quota reached."}"#;
        assert_eq!(
            diagnostic_at("google.agy", Channel::StartupStderr, no_time, now),
            None
        );
    }
}

#[cfg(test)]
mod rvquotahold2_tests {
    use super::*;

    #[test]
    fn rvquotahold2_agy_third_party_plain_line_matches_without_json() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let plain = "error: Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 109h53m42s.";
        let diag = diagnostic_at("google.agy", Channel::StartupStderr, plain, now)
            .expect("third-party plain line matches");
        assert_eq!(diag.class, FailureClass::QuotaExhausted);
        assert_eq!(
            diag.reset_at,
            Some(now + Duration::from_secs(109 * 3600 + 53 * 60 + 42))
        );
    }

    #[test]
    fn codex_signed_out_sentences_classify_auth_failed() {
        // These three messages from Codex 0.163.0
        // all indicate a signed-out session.
        for line in [
            "no Codex credentials were found. Run `codex login` or provide an API key through a supported auth env var.",
            "stored credentials are incomplete. Run `codex login` again or provide a supported auth env var.",
            "ChatGPT account ID not available, please re-run `codex login`",
        ] {
            let diag = diagnostic_at("openai.codex", Channel::StartupStderr, line, UNIX_EPOCH)
                .expect("codex signed-out line matches");
            assert_eq!(diag.class, FailureClass::AuthFailed);
        }
        assert_eq!(
            diagnostic_at(
                "openai.codex",
                Channel::StartupStderr,
                "all systems operational",
                UNIX_EPOCH
            ),
            None
        );
    }

    #[test]
    fn agy_signed_out_reports_classify_auth_failed() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let bare = "You are not logged into Antigravity.";
        let diag = diagnostic_at("google.agy", Channel::StartupStderr, bare, now)
            .expect("agy signed-out sentence matches");
        assert_eq!(diag.class, FailureClass::AuthFailed);
        let enveloped = r#"AGY_ERROR: {"short_error":"You are not logged into Antigravity.","status":"UNAUTHENTICATED","error_code":401}"#;
        let diag2 = diagnostic_at("google.agy", Channel::StartupStderr, enveloped, now)
            .expect("agy UNAUTHENTICATED envelope matches");
        assert_eq!(diag2.class, FailureClass::AuthFailed);
        assert_eq!(
            diagnostic_at("google.agy", Channel::StartupStderr, "all good", now),
            None
        );
    }
}
