//! Subscription windows shared by admission and usage status.
use std::time::SystemTime;

pub fn windows(runtime: &str) -> &'static [&'static str] {
    match runtime {
        "meta.muse" => &["short", "weekly"],
        "google.agy" => &["five_hour", "weekly"],
        _ => &[],
    }
}

/// Codex reports its window names with each answer. The other subscription
/// sources have window names in their registry.
pub fn has_defaults(runtime: &str) -> bool {
    runtime == "openai.codex" || !windows(runtime).is_empty()
}

/// The window key preserves the exact duration in minutes. The familiar
/// names encode exact durations; two missing durations keep separate slots.
pub fn codex_window(minutes: Option<u64>, slot: &str) -> String {
    match minutes.filter(|n| *n > 0 && n.checked_mul(60).is_some()) {
        Some(300) => "five_hour".into(),
        Some(10_080) => "weekly".into(),
        Some(n) => format!("{n}m"),
        None => format!("{slot}_unknown"),
    }
}

fn minutes(window: &str) -> Option<u64> {
    let window = window.strip_suffix("_secondary").unwrap_or(window);
    match window {
        "five_hour" => Some(300),
        "weekly" => Some(10_080),
        value => value.strip_suffix('m')?.parse().ok().filter(|n| *n > 0),
    }
}

pub fn unknown_codex_window(runtime: &str, window: &str) -> bool {
    runtime == "openai.codex" && (window == "unknown" || window.ends_with("_unknown"))
}

pub fn short_window(window: &str) -> bool {
    window == "short" || minutes(window).is_some_and(|n| n <= 360)
}

/// The time at which a paced window lets `used` percent through again.
pub fn pace_allows_at(window: &str, used: f64, reset: SystemTime) -> SystemTime {
    if short_window(window) || used >= 100.0 {
        return reset;
    }
    minutes(window)
        .and_then(|n| {
            std::time::Duration::try_from_secs_f64((110.0 - used) / 100.0 * (n as f64 * 60.0)).ok()
        })
        .and_then(|left| reset.checked_sub(left))
        .unwrap_or(reset)
}

/// Percent used at the line. A reading exactly on the line still admits.
pub fn line(
    runtime: &str,
    window: &str,
    reset: Option<SystemTime>,
    now: SystemTime,
) -> Option<f64> {
    if !has_defaults(runtime) {
        return None;
    }
    if short_window(window) {
        return Some(70.0);
    }
    let seconds = minutes(window)? as f64 * 60.0;
    let left = reset?.duration_since(now).ok()?.as_secs_f64();
    Some((110.0 - 100.0 * left / seconds).clamp(10.0, 100.0))
}

pub fn automatic_pacing(runtime: &str, settings: &crate::pacing_settings::UsageSettings) -> bool {
    settings.pacing.enabled
        && has_defaults(runtime)
        && crate::pacing_settings::reserve_percent_for(&settings.pacing, runtime) == 0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HoldReason {
    Exhausted,
    Reserve,
    Paced { line: f64 },
    OverPace,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowHold {
    pub reason: HoldReason,
    pub until: Option<SystemTime>,
}

impl WindowHold {
    pub fn description(self, window: &str) -> String {
        let until = self.until.map_or_else(
            || "unknown / 未知".into(),
            crate::present::quota_utc_timestamp,
        );
        let reason = match self.reason {
            HoldReason::Exhausted => "quota exhausted, reset",
            HoldReason::Reserve => "reserve floor reached, reset",
            HoldReason::Paced { .. } | HoldReason::OverPace => "pacing waits until",
        };
        let zh = match self.reason {
            HoldReason::Exhausted => "配額已用盡，重設",
            HoldReason::Reserve => "已達保留下限，重設",
            HoldReason::Paced { .. } | HoldReason::OverPace => "配速暫停，等到",
        };
        format!("{window} {reason} {until} / {window} {zh} {until}")
    }
}

/// A hold frees before the vendor's reset only when every covering
/// window has at least this much room left. A little room keeps the
/// hold: starting on it would stall halfway. One constant, no option.
pub const QUOTA_RELEASE_ROOM_PERCENT: f64 = 5.0;

/// Shared hold verdict for an occupied window. The configured reserve and
/// pacing apply only to a known duration on a Codex account.
pub fn window_hold(
    quota: &wefton_contracts::usage_records::QuotaIdentity,
    used: Option<f64>,
    remaining: Option<f64>,
    reset: Option<SystemTime>,
    reserve: f64,
    paced: bool,
    now: SystemTime,
) -> Option<WindowHold> {
    if reset.is_some_and(|at| at <= now) || quota.model_scope.as_deref() == Some("") {
        return None;
    }
    let reason = if used.is_some_and(|pct| pct >= 100.0) || remaining.is_some_and(|pct| pct <= 0.0)
    {
        HoldReason::Exhausted
    } else if unknown_codex_window(&quota.runtime_or_route_id, &quota.window) {
        return None;
    } else if remaining.is_some_and(|pct| pct <= reserve) {
        HoldReason::Reserve
    } else {
        let limit = paced
            .then(|| line(&quota.runtime_or_route_id, &quota.window, reset, now))
            .flatten()?;
        let used = used.filter(|pct| *pct > limit)?;
        return Some(WindowHold {
            reason: HoldReason::Paced { line: limit },
            until: reset.map(|at| pace_allows_at(&quota.window, used, at)),
        });
    };
    Some(WindowHold {
        reason,
        until: reset,
    })
}

pub fn exhaustion_text(pool: &str, group: &str, reset: Option<SystemTime>) -> String {
    let label = reset
        .map(|at| {
            let secs = at
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!(
                "{} ({})",
                crate::present::quota_utc_timestamp(at),
                wefton_foundation::local_time::local_text(secs)
            )
        })
        .unwrap_or_else(|| "unknown / 未知".into());
    format!(
        "Runtime pool is held. {pool} ({group}) quota exhausted, reset {label} / 執行環境資源池已暫停。{pool}（{group}）配額已用盡，重設 {label}"
    )
}

#[cfg(test)]
mod tests {
    use crate::read_parse::{ParseOutcome, parse_source_output, select_family, source_families};

    #[test]
    fn g36_muse_stream_allowance() {
        let family = select_family(&source_families().unwrap(), "meta.muse").unwrap();
        let line =
            include_str!("../../transports/tests/it/fixtures/rt24/muse_stream_fixture.jsonl")
                .lines()
                .find(|s| s.contains("run_usage"))
                .unwrap();
        let ParseOutcome::Windows(rows) = parse_source_output(&family, line) else {
            panic!("missing run_usage allowance")
        };
        assert!(
            rows.iter()
                .any(|w| w.window == "short" && w.used_percent == 8.0)
        );
        assert!(
            rows.iter()
                .any(|w| w.window == "weekly" && w.used_percent == 27.0)
        );
    }
}

#[cfg(test)]
mod pace_until_tests {
    use super::{line, pace_allows_at};
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn the_stated_time_is_when_the_hold_ends() {
        let reset = UNIX_EPOCH + Duration::from_secs(10_000_000);
        let until = pace_allows_at("weekly", 58.0, reset);
        let at = |now| {
            let line = line("openai.codex", "weekly", Some(reset), now);
            line.is_some_and(|limit| 58.0 > limit)
        };
        assert!(at(until - Duration::from_secs(600)));
        assert!(!at(until + Duration::from_secs(1)));
        assert_eq!(pace_allows_at("weekly", 100.0, reset), reset);
        assert_eq!(pace_allows_at("short", 80.0, reset), reset);
    }
}
