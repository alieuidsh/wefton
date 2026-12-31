use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
const MAX_PLAIN_KEY: usize = 128 - 39;
const COUNTDOWN_WINDOWS: [&str; 3] = ["weekly", "monthly", "model_weekly"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyOnceKind {
    Alert,
    Countdown,
    Budget,
    Pace,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyOnceKey {
    pub scope: Vec<String>,
    pub window: String,
    pub bucket: String,
}
pub fn notify_once_key(
    kind: crate::notify_once::NotifyOnceKind,
    key: &crate::notify_once::NotifyOnceKey,
) -> String {
    let runtime = key.scope.first().map_or("", String::as_str);
    let pool = key.scope.get(1).map_or("", String::as_str);
    let (reset, suffix) = key.bucket.rsplit_once(':').unwrap_or((&key.bucket, ""));
    match kind {
        NotifyOnceKind::Alert => {
            let plain = format!("usage:{runtime}:{pool}:{}:{reset}:{suffix}", key.window);
            let ok = plain.len() <= MAX_PLAIN_KEY
                && plain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'));
            if ok {
                plain
            } else {
                format!(
                    "usage:{}",
                    hash48(runtime, pool, &key.window, reset, suffix)
                )
            }
        }
        NotifyOnceKind::Countdown => format!(
            "usage:countdown:{}",
            hash48(runtime, pool, &key.window, reset, suffix)
        ),
        NotifyOnceKind::Budget => format!("budget-exhausted:{runtime}:{}", key.bucket),
        NotifyOnceKind::Pace => format!(
            "usage:pace:{}",
            hash48(runtime, pool, &key.window, reset, suffix)
        ),
    }
}

pub fn pace_key(
    runtime: &str,
    pool: &str,
    window: &str,
    resets_at: std::time::SystemTime,
    crossing: u64,
) -> crate::notify_once::NotifyOnceKey {
    NotifyOnceKey {
        scope: vec![runtime.to_string(), pool.to_string()],
        window: window.to_string(),
        bucket: format!("{}:{crossing}", iso_millis(resets_at)),
    }
}
pub fn alert_key(
    runtime: &str,
    pool: &str,
    window: &str,
    resets_at: std::time::SystemTime,
    step: u32,
) -> crate::notify_once::NotifyOnceKey {
    NotifyOnceKey {
        scope: vec![runtime.to_string(), pool.to_string()],
        window: window.to_string(),
        bucket: format!("{}:{step}", iso_millis(resets_at)),
    }
}
pub fn countdown_key(
    runtime: &str,
    pool: &str,
    window: &str,
    resets_at: std::time::SystemTime,
    hours_left: u64,
) -> crate::notify_once::NotifyOnceKey {
    NotifyOnceKey {
        scope: vec![runtime.to_string(), pool.to_string()],
        window: window.to_string(),
        bucket: format!("{}:{hours_left}", iso_millis(resets_at)),
    }
}
pub fn countdown_hours_left(
    window: &str,
    resets_at: std::time::SystemTime,
    now: std::time::SystemTime,
    countdown_hours: u64,
) -> Option<u64> {
    if countdown_hours == 0 || !COUNTDOWN_WINDOWS.contains(&window) {
        return None;
    }
    let left = epoch_millis(resets_at) - epoch_millis(now);
    if left <= 0 || left > i128::from(countdown_hours) * 3_600_000 {
        return None;
    }
    Some(u64::try_from((left + 3_599_999) / 3_600_000).unwrap_or(u64::MAX))
}
pub fn budget_exhausted_key(
    runtime_plugin_id: &str,
    window_ends: Option<std::time::SystemTime>,
    epoch: u64,
) -> crate::notify_once::NotifyOnceKey {
    NotifyOnceKey {
        scope: vec![runtime_plugin_id.to_string()],
        window: "budget".to_string(),
        bucket: window_ends
            .map(iso_millis)
            .unwrap_or_else(|| format!("epoch-{epoch}")),
    }
}
fn hash48(runtime: &str, pool: &str, window: &str, reset: &str, number: &str) -> String {
    let mut text = String::from("[");
    for part in [runtime, pool, window, reset] {
        push_json_string(&mut text, part);
        text.push(',');
    }
    text.push_str(number);
    text.push(']');
    Sha256::digest(text.as_bytes())
        .iter()
        .take(24)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}
fn epoch_millis(at: SystemTime) -> i128 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i128)
        .unwrap_or_else(|e| {
            let nanos = e.duration().as_nanos();
            -i128::try_from(nanos.div_ceil(1_000_000)).unwrap_or(i128::MIN)
        })
}
fn iso_millis(at: SystemTime) -> String {
    let millis = epoch_millis(at);
    let days = millis.div_euclid(86_400_000) as i64;
    let rem = millis.rem_euclid(86_400_000) as u64;
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let day = doy - (153 * mp + 2) / 5 + 1;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}
