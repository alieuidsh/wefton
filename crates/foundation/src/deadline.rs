//! Parse a deadline once, and keep the instant as Unix milliseconds in UTC.

use crate::core_error::{ErrorCode, WeftonError};
use std::time::{SystemTime, UNIX_EPOCH};
use time::{OffsetDateTime, format_description::well_known::Iso8601};

pub fn unix_ms(at: SystemTime) -> Option<i64> {
    match at.duration_since(UNIX_EPOCH) {
        Ok(span) => i64::try_from(span.as_millis()).ok(),
        Err(error) => i64::try_from(error.duration().as_nanos().div_ceil(1_000_000))
            .ok()
            .and_then(i64::checked_neg),
    }
}

pub fn parse(when: &str, now: i64) -> Result<i64, WeftonError> {
    let when = when.trim();
    let due = if let Some(relative) = when.strip_prefix('+').filter(|_| when.len() <= 48) {
        relative
            .split_at_checked(relative.len().saturating_sub(1))
            .and_then(|(digits, unit)| {
                let unit = match unit {
                    "m" => 60_000,
                    "h" => 3_600_000,
                    "d" => 86_400_000,
                    _ => return None,
                };
                if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                let span = digits.parse::<i64>().ok()?.checked_mul(unit)?;
                now.checked_add(span)
            })
    } else if when.len() <= 48 {
        OffsetDateTime::parse(when, &Iso8601::DEFAULT)
            .ok()
            .and_then(|at| i64::try_from(at.unix_timestamp_nanos().div_euclid(1_000_000)).ok())
    } else {
        None
    };
    due.filter(|at| OffsetDateTime::from_unix_timestamp(at.div_euclid(1000)).is_ok())
        .ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Use an ISO date and time with a UTC offset, or a duration like +90m, +4h, or +2d. / 請使用含 UTC 時差的 ISO 日期與時間，或 +90m、+4h、+2d 格式的時長。".into(),
            details: Default::default(),
        })
}

pub fn display(at: i64) -> String {
    crate::local_time::local_text_with_seconds(at.div_euclid(1000))
}
