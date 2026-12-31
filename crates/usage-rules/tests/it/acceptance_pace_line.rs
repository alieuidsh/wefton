use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_usage_rules::notify_once::{NotifyOnceKind, notify_once_key, pace_key};
use wefton_usage_rules::pace_line::{
    PaceReading, PaceStatus, PaceWarnState, PaceWindow, allowance_per_hour, burn_per_hour,
    pace_status, pool_line, should_warn, window_line,
};
use wefton_usage_rules::pacing_settings::{reserve_percent_for, resolve_usage_settings};

const NOW: u64 = 1_794_218_400;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW)
}

fn window(name: &str, remaining: f64, reserve: f64, reset_in_secs: Option<u64>) -> PaceWindow {
    PaceWindow {
        window: name.to_string(),
        remaining_percent: remaining,
        reserve_percent: reserve,
        reset_at: reset_in_secs.map(|s| now() + Duration::from_secs(s)),
    }
}

fn reading(age_secs: u64, used: f64) -> PaceReading {
    PaceReading {
        observed_at: now() - Duration::from_secs(age_secs),
        used_percent: used,
    }
}

#[test]
fn pace_owner_example_100pct_7days() {
    let allowance = allowance_per_hour(
        100.0,
        0.0,
        Some(now() + Duration::from_secs(7 * 24 * 3600)),
        now(),
    )
    .expect("known allowance");
    assert_eq!(format!("{allowance:.3}"), "0.595");
    assert!((allowance - 100.0 / 168.0).abs() < 1e-12);
}

#[test]
fn pace_owner_example_90pct_4days() {
    let allowance = allowance_per_hour(
        90.0,
        0.0,
        Some(now() + Duration::from_secs(4 * 24 * 3600)),
        now(),
    )
    .expect("known allowance");
    assert_eq!(format!("{allowance:.3}"), "0.938");
    assert!((allowance - 0.9375).abs() < 1e-12);
}

#[test]
fn pace_reserve_above_remaining_gives_zero_allowance() {
    let allowance = allowance_per_hour(5.0, 15.0, Some(now() + Duration::from_secs(3600)), now());
    assert_eq!(allowance, Some(0.0));
    assert_eq!(
        pace_status(allowance, Some(0.0)),
        PaceStatus::OnPace,
        "zero burn against zero allowance is on pace"
    );
    assert_eq!(
        pace_status(allowance, Some(0.1)),
        PaceStatus::OverPace,
        "any burn against zero allowance is over pace"
    );
}

#[test]
fn pace_tightest_window_wins() {
    let windows = vec![
        window("weekly", 50.0, 0.0, Some(100 * 3600)),
        window("monthly", 50.0, 0.0, Some(500 * 3600)),
    ];
    let pool = pool_line(&windows, &[reading(3000, 10.0), reading(600, 11.0)], now());
    assert_eq!(pool.window.as_deref(), Some("monthly"));
    assert!((pool.allowance_per_hour.unwrap_or(-1.0) - 0.1).abs() < 1e-12);
}

#[test]
fn pace_tightest_tie_breaks_by_earliest_reset() {
    let windows = vec![
        window("weekly", 20.0, 0.0, Some(20 * 3600)),
        window("5-hour", 10.0, 0.0, Some(10 * 3600)),
    ];
    let pool = pool_line(&windows, &[reading(3000, 10.0), reading(600, 11.0)], now());
    assert_eq!(pool.window.as_deref(), Some("5-hour"));
    assert!((pool.allowance_per_hour.unwrap_or(-1.0) - 1.0).abs() < 1e-12);
}

#[test]
fn pace_unknown_reset_gives_unknown() {
    let line = window_line(
        &window("weekly", 50.0, 0.0, None),
        &[reading(3000, 10.0), reading(600, 11.0)],
        now(),
    );
    assert_eq!(line.allowance_per_hour, None);
    assert_eq!(line.status, PaceStatus::Unknown);
    let pool = pool_line(
        &[window("weekly", 50.0, 0.0, None)],
        &[reading(3000, 10.0), reading(600, 11.0)],
        now(),
    );
    assert_eq!(pool.window, None);
    assert_eq!(pool.allowance_per_hour, None);
    assert_eq!(pool.status, PaceStatus::Unknown);
}

#[test]
fn pace_unknown_windows_are_skipped_for_tightest() {
    let windows = vec![
        window("weekly", 50.0, 0.0, None),
        window("monthly", 50.0, 0.0, Some(500 * 3600)),
    ];
    let pool = pool_line(&windows, &[reading(3600, 10.0), reading(0, 10.05)], now());
    assert_eq!(pool.window.as_deref(), Some("monthly"));
    assert_eq!(pool.status, PaceStatus::OnPace);
}

#[test]
fn pace_fewer_than_two_readings_gives_unknown() {
    assert_eq!(burn_per_hour(&[], now()), None);
    assert_eq!(burn_per_hour(&[reading(600, 11.0)], now()), None);
    let old_only = [reading(7200, 5.0), reading(600, 11.0)];
    assert_eq!(
        burn_per_hour(&old_only, now()),
        None,
        "a reading older than 60 minutes is outside the burn window"
    );
    let line = window_line(
        &window("weekly", 50.0, 0.0, Some(100 * 3600)),
        &[reading(600, 11.0)],
        now(),
    );
    assert_eq!(line.status, PaceStatus::Unknown);
}

#[test]
fn pace_same_instant_readings_give_unknown_burn() {
    let at = now() - Duration::from_secs(600);
    let readings = vec![
        PaceReading {
            observed_at: at,
            used_percent: 10.0,
        },
        PaceReading {
            observed_at: at,
            used_percent: 12.0,
        },
    ];
    assert_eq!(burn_per_hour(&readings, now()), None);
}

#[test]
fn pace_zero_burn_is_under_pace() {
    let line = window_line(
        &window("weekly", 50.0, 0.0, Some(100 * 3600)),
        &[reading(3000, 40.0), reading(600, 40.0)],
        now(),
    );
    assert_eq!(line.burn_per_hour, Some(0.0));
    assert_eq!(line.status, PaceStatus::UnderPace);
}

#[test]
fn pace_negative_burn_is_under_pace() {
    assert_eq!(pace_status(Some(1.0), Some(-0.5)), PaceStatus::UnderPace);
}

#[test]
fn pace_burn_equal_to_allowance_is_on_pace() {
    let line = window_line(
        &window("weekly", 12.0, 0.0, Some(12 * 3600)),
        &[reading(3600, 10.0), reading(0, 11.0)],
        now(),
    );
    assert!((line.allowance_per_hour.unwrap_or(-1.0) - 1.0).abs() < 1e-12);
    assert!((line.burn_per_hour.unwrap_or(-1.0) - 1.0).abs() < 1e-12);
    assert_eq!(line.status, PaceStatus::OnPace);
}

#[test]
fn pace_factor_boundaries() {
    assert_eq!(pace_status(Some(1.0), Some(1.5)), PaceStatus::OnPace);
    assert_eq!(pace_status(Some(1.0), Some(1.5001)), PaceStatus::OverPace);
    assert_eq!(pace_status(Some(1.0), Some(0.5)), PaceStatus::OnPace);
    assert_eq!(pace_status(Some(1.0), Some(0.4999)), PaceStatus::UnderPace);
    assert_eq!(pace_status(Some(0.0), Some(0.0)), PaceStatus::OnPace);
    assert_eq!(pace_status(Some(0.0), Some(-0.1)), PaceStatus::UnderPace);
    assert_eq!(pace_status(None, Some(1.0)), PaceStatus::Unknown);
    assert_eq!(pace_status(Some(1.0), None), PaceStatus::Unknown);
    assert_eq!(pace_status(Some(1.0), Some(f64::NAN)), PaceStatus::Unknown);
}

#[test]
fn pace_hours_left_at_or_before_now_is_unknown() {
    assert_eq!(
        allowance_per_hour(50.0, 0.0, Some(now()), now()),
        None,
        "reset now means zero hours left"
    );
    assert_eq!(
        allowance_per_hour(50.0, 0.0, Some(now() - Duration::from_secs(1)), now()),
        None,
        "a past reset never guesses"
    );
}

#[test]
fn pace_should_warn_only_on_entry_to_over_pace() {
    assert!(should_warn(None, PaceStatus::OverPace));
    assert!(should_warn(Some(PaceStatus::OnPace), PaceStatus::OverPace));
    assert!(should_warn(
        Some(PaceStatus::UnderPace),
        PaceStatus::OverPace
    ));
    assert!(should_warn(Some(PaceStatus::Unknown), PaceStatus::OverPace));
    assert!(!should_warn(
        Some(PaceStatus::OverPace),
        PaceStatus::OverPace
    ));
    assert!(!should_warn(None, PaceStatus::OnPace));
    assert!(!should_warn(None, PaceStatus::UnderPace));
    assert!(!should_warn(None, PaceStatus::Unknown));
    assert!(!should_warn(Some(PaceStatus::OverPace), PaceStatus::OnPace));
    assert!(!should_warn(
        Some(PaceStatus::OnPace),
        PaceStatus::UnderPace
    ));
}

#[test]
fn pace_warns_once_then_again_after_drop_back() {
    let mut state = PaceWarnState::new();
    assert_eq!(state.transition(PaceStatus::OverPace), Some(1));
    assert_eq!(state.transition(PaceStatus::OverPace), None);
    assert_eq!(state.transition(PaceStatus::OverPace), None);
    assert_eq!(state.transition(PaceStatus::OnPace), None);
    assert_eq!(state.transition(PaceStatus::OverPace), Some(2));
    assert_eq!(state.transition(PaceStatus::UnderPace), None);
    assert_eq!(state.transition(PaceStatus::OverPace), Some(3));
}

#[test]
fn pace_under_and_unknown_never_warn_and_unknown_keeps_state() {
    let mut state = PaceWarnState::new();
    assert_eq!(state.transition(PaceStatus::UnderPace), None);
    assert_eq!(state.transition(PaceStatus::Unknown), None);
    assert_eq!(state.transition(PaceStatus::OverPace), Some(1));
    assert_eq!(state.transition(PaceStatus::Unknown), None);
    assert_eq!(
        state.transition(PaceStatus::OverPace),
        None,
        "unknown does not reset the stored over_pace warning state"
    );
    assert_eq!(state.transition(PaceStatus::UnderPace), None);
    assert_eq!(state.transition(PaceStatus::OverPace), Some(2));
}

#[test]
fn pace_key_covers_pool_window_reset_and_crossing() {
    let reset = now() + Duration::from_secs(7 * 3600);
    let first = notify_once_key(
        NotifyOnceKind::Pace,
        &pace_key("codex", "main", "weekly", reset, 1),
    );
    assert!(first.starts_with("usage:pace:"));
    assert_eq!(
        first,
        notify_once_key(
            NotifyOnceKind::Pace,
            &pace_key("codex", "main", "weekly", reset, 1)
        ),
        "same transition renders the same key"
    );
    assert_ne!(
        first,
        notify_once_key(
            NotifyOnceKind::Pace,
            &pace_key("codex", "main", "weekly", reset, 2)
        ),
        "a new crossing after dropping back mints a new key"
    );
    assert_ne!(
        first,
        notify_once_key(
            NotifyOnceKind::Pace,
            &pace_key("codex", "main", "weekly", reset + Duration::from_secs(1), 1)
        ),
        "a new reset time mints a new key"
    );
    assert_ne!(
        first,
        notify_once_key(
            NotifyOnceKind::Pace,
            &pace_key("codex", "main", "monthly", reset, 1)
        )
    );
    assert!(
        first.len() <= 128
            && first
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    );
}

fn pacing_object(
    pairs: Vec<(&str, wefton_foundation::core_error::JsonValue)>,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::JsonValue as V;
    V::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect::<BTreeMap<_, _>>(),
    )
}

#[test]
fn pace_reserve_defaults_to_zero_and_reads_codex_15() {
    use wefton_foundation::core_error::JsonValue as V;
    let defaults = resolve_usage_settings(None).unwrap();
    assert!(defaults.pacing.reserve_percent_by_runtime.is_empty());
    assert_eq!(reserve_percent_for(&defaults.pacing, "codex"), 0);
    let options = pacing_object(vec![(
        "pacing",
        pacing_object(vec![(
            "reserve_percent_by_runtime",
            pacing_object(vec![(
                "codex",
                V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(15)),
            )]),
        )]),
    )]);
    let settings = resolve_usage_settings(Some(&options)).unwrap();
    assert_eq!(reserve_percent_for(&settings.pacing, "codex"), 15);
    assert_eq!(reserve_percent_for(&settings.pacing, "Codex"), 15);
    assert_eq!(reserve_percent_for(&settings.pacing, "claude"), 0);
}

#[test]
fn pace_reserve_accepts_unknown_runtime_ids_and_rejects_bad_values() {
    use wefton_foundation::core_error::{JsonNumber as N, JsonValue as V};
    let options = pacing_object(vec![(
        "pacing",
        pacing_object(vec![(
            "reserve_percent_by_runtime",
            pacing_object(vec![("weird-rt.9", V::Number(N::Unsigned(3)))]),
        )]),
    )]);
    let settings = resolve_usage_settings(Some(&options)).unwrap();
    assert_eq!(reserve_percent_for(&settings.pacing, "weird-rt.9"), 3);
    for (value, key) in [
        (
            V::Number(N::Float(1.5)),
            "pacing.reserve_percent_by_runtime.codex",
        ),
        (
            V::Number(N::Unsigned(101)),
            "pacing.reserve_percent_by_runtime.codex",
        ),
        (
            V::String("15".to_string()),
            "pacing.reserve_percent_by_runtime.codex",
        ),
    ] {
        let options = pacing_object(vec![(
            "pacing",
            pacing_object(vec![(
                "reserve_percent_by_runtime",
                pacing_object(vec![("codex", value)]),
            )]),
        )]);
        let error = resolve_usage_settings(Some(&options)).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert_eq!(error.details.get("key"), Some(&V::String(key.to_string())));
        assert!(error.message.contains(key));
    }
    let options = pacing_object(vec![(
        "pacing",
        pacing_object(vec![("reserve_percent_by_runtime", V::Bool(true))]),
    )]);
    let error = resolve_usage_settings(Some(&options)).unwrap_err();
    assert_eq!(
        error.details.get("key"),
        Some(&V::String("pacing.reserve_percent_by_runtime".to_string()))
    );
}
