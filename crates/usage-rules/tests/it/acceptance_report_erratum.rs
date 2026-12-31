use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_check_records::AlertState;
use wefton_usage_rules::pacing_settings::{IdleReminderSettings, PacingSettings, UsageSettings};
use wefton_usage_rules::read_parse::ParsedWindow;
use wefton_usage_rules::report::{alert_step_for, default_weekly_alert_step, diff_usage};

fn settings() -> UsageSettings {
    UsageSettings {
        check_minutes: 30,
        step_percent: 10,
        weekly_step_percent: 5,
        runtimes: None,
        block_on_exhausted: false,
        reset_countdown_hours: 0,
        fallback_turns_per_day: None,
        extra_spend_cents: None,
        idle_reminder: IdleReminderSettings {
            enabled: false,
            idle_hours: 8,
            min_remaining_percent: 50,
            repeat_hours: 8,
            runtimes: None,
            notify: vec![],
        },
        pacing: PacingSettings {
            enabled: true,
            reserve_percent_by_runtime: BTreeMap::new(),
        },
        display_zone: None,
    }
}
fn row(window: &str, used: f64) -> ParsedWindow {
    ParsedWindow {
        runtime: "r".into(),
        pool: "p".into(),
        window: window.into(),
        used_percent: used,
        remaining_percent: 100.0 - used,
        resets_at: UNIX_EPOCH,
        limited: None,
        experimental: false,
        model_scope: None,
    }
}
fn empty() -> AlertState {
    AlertState {
        version: 1,
        windows: BTreeMap::new(),
    }
}
fn steps(window: &str, override_step: Option<u32>) -> Vec<u32> {
    let initial = diff_usage(&[row(window, 4.0)], &empty(), &settings(), override_step).state;
    diff_usage(&[row(window, 11.0)], &initial, &settings(), override_step)
        .alerts
        .iter()
        .map(|a| a.step)
        .collect()
}
#[test]
fn weekly_multiple_crossings() {
    assert_eq!(default_weekly_alert_step(), 5);
    assert_eq!(steps("weekly", None), vec![5, 10]);
}
#[test]
fn five_hour_crossing() {
    assert_eq!(steps("five_hour", None), vec![10]);
}
#[test]
fn repeated_read() {
    let state = diff_usage(&[row("weekly", 11.0)], &empty(), &settings(), None).state;
    assert!(
        diff_usage(&[row("weekly", 11.0)], &state, &settings(), None)
            .alerts
            .is_empty()
    );
}
#[test]
fn weekly_reset() {
    let state = diff_usage(&[row("weekly", 7.0)], &empty(), &settings(), None).state;
    let mut changed = row("weekly", 6.0);
    changed.resets_at += Duration::from_secs(7 * 24 * 60 * 60);
    let out = diff_usage(&[changed], &state, &settings(), None);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![5]
    );
}
#[test]
fn explicit_override() {
    let initial = [row("weekly", 4.0), row("five_hour", 4.0)];
    let state = diff_usage(&initial, &empty(), &settings(), Some(20)).state;
    let next = [row("weekly", 21.0), row("five_hour", 21.0)];
    let out = diff_usage(&next, &state, &settings(), Some(20));
    assert_eq!(
        out.alerts
            .iter()
            .map(|a| (a.window.as_str(), a.step))
            .collect::<Vec<_>>(),
        vec![("weekly", 20), ("five_hour", 20)]
    );
}
#[test]
fn other_window() {
    assert_eq!(alert_step_for("short", &settings(), None), 10);
    assert_eq!(steps("short", None), vec![10]);
}

#[test]
fn extra_window_labels_report() {
    let config = settings();
    for window in ["", "  ", "unknown", "週"] {
        assert_eq!(alert_step_for(window, &config, None), 10);
    }
}

#[test]
fn extra_zero_setting_report() {
    let mut config = settings();
    assert_eq!(alert_step_for("weekly", &config, Some(0)), 0);
    config.weekly_step_percent = 0;
    let out = diff_usage(&[row("weekly", 2.0)], &empty(), &config, None);
    assert!(out.alerts.is_empty());
}

#[test]
fn extra_configured_steps_report() {
    let mut config = settings();
    config.step_percent = 20;
    config.weekly_step_percent = 10;
    for (window, step) in [("weekly", 10), ("five_hour", 20), ("short", 20)] {
        assert_eq!(alert_step_for(window, &config, None), step);
        assert_eq!(alert_step_for(window, &config, Some(7)), 7);
        let state = diff_usage(&[row(window, 4.0)], &empty(), &config, None).state;
        let out = diff_usage(&[row(window, f64::from(step) + 1.0)], &state, &config, None);
        assert_eq!(
            out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
            vec![step]
        );
    }
}

#[test]
fn extra_shift_and_lower_usage_alerts_report() {
    let state = diff_usage(&[row("weekly", 55.0)], &empty(), &settings(), None).state;
    let mut shifted = row("weekly", 55.0);
    shifted.resets_at += Duration::from_secs(30);
    let shifted_result = diff_usage(&[shifted], &state, &settings(), None);
    assert!(shifted_result.resets.is_empty());
    assert!(shifted_result.alerts.is_empty());
    let lowered = diff_usage(&[row("weekly", 25.0)], &state, &settings(), None);
    assert_eq!(lowered.resets.len(), 1);
    assert_eq!(
        lowered.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![5, 10, 15, 20, 25]
    );
}

fn dated_row(window: &str, used: f64, seconds_later: u64) -> ParsedWindow {
    let mut reading = row(window, used);
    reading.resets_at = UNIX_EPOCH + Duration::from_secs(1_793_430_000 + seconds_later);
    reading
}

#[test]
fn u2_reset_shift_no_repeat_alert_report() {
    let initial = dated_row("weekly", 55.0, 0);
    let saved = diff_usage(&[initial], &empty(), &settings(), None).state;
    let changed = dated_row("weekly", 55.0, 30 * 60);
    let result = diff_usage(std::slice::from_ref(&changed), &saved, &settings(), None);
    assert!(result.alerts.is_empty());
    assert_eq!(result.resets.len(), 1);
    assert_eq!(
        result.state.windows["r|p|weekly"].resets_at,
        changed.resets_at
    );
    let repeat = diff_usage(&[changed], &result.state, &settings(), None);
    assert!(repeat.alerts.is_empty());
    assert!(repeat.resets.is_empty());
}

#[test]
fn u2_five_hour_shift_no_repeat_report() {
    let saved = diff_usage(
        &[dated_row("five_hour", 35.0, 0)],
        &empty(),
        &settings(),
        None,
    )
    .state;
    let result = diff_usage(
        &[dated_row("five_hour", 35.0, 2 * 60 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert!(result.alerts.is_empty());
    assert_eq!(result.resets.len(), 1);
}

#[test]
fn u2_weekly_half_window_new_report() {
    let saved = diff_usage(&[dated_row("weekly", 11.0, 0)], &empty(), &settings(), None).state;
    let result = diff_usage(
        &[dated_row("weekly", 11.0, 84 * 60 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert_eq!(result.resets.len(), 1);
    assert_eq!(
        result.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![5, 10]
    );
    assert!(
        result
            .alerts
            .iter()
            .all(|a| !a.critical && a.skipped.is_empty())
    );
}

#[test]
fn u2_five_hour_half_window_new_report() {
    let saved = diff_usage(
        &[dated_row("five_hour", 35.0, 0)],
        &empty(),
        &settings(),
        None,
    )
    .state;
    let result = diff_usage(
        &[dated_row("five_hour", 35.0, 150 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert_eq!(
        result.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![10, 20, 30]
    );
}

#[test]
fn u2_other_window_shift_report() {
    let saved = diff_usage(
        &[dated_row("model_weekly", 25.0, 0)],
        &empty(),
        &settings(),
        None,
    )
    .state;
    let short = diff_usage(
        &[dated_row("model_weekly", 25.0, 5 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert!(short.alerts.is_empty());
    assert!(short.resets.is_empty());
    let long = diff_usage(
        &[dated_row("model_weekly", 25.0, 2 * 60 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert_eq!(
        long.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![10, 20]
    );
}

#[test]
fn extra_reset_line_after_notified_step_report() {
    let mut saved = diff_usage(&[dated_row("weekly", 0.0, 0)], &empty(), &settings(), None).state;
    saved
        .windows
        .get_mut("r|p|weekly")
        .expect("saved weekly entry")
        .step = 10;
    let result = diff_usage(
        &[dated_row("weekly", 0.0, 30 * 60)],
        &saved,
        &settings(),
        None,
    );
    assert_eq!(result.resets.len(), 1);
    assert!(result.alerts.is_empty());
}

#[test]
fn usage_settings_keep_independent_defaults_and_validate_keys() {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber as N, JsonValue as V};
    use wefton_usage_rules::pacing_settings::{NotifyTarget, resolve_usage_settings};
    let defaults = resolve_usage_settings(None).unwrap();
    assert_eq!(
        (
            defaults.check_minutes,
            defaults.step_percent,
            defaults.weekly_step_percent
        ),
        (30, 10, 5)
    );
    assert!(defaults.block_on_exhausted);
    assert!(!defaults.pacing.enabled);
    assert!(!defaults.idle_reminder.enabled);
    assert_eq!(
        (
            defaults.idle_reminder.idle_hours,
            defaults.idle_reminder.min_remaining_percent,
            defaults.idle_reminder.repeat_hours
        ),
        (8, 50, 8)
    );
    assert_eq!(defaults.idle_reminder.notify, vec![NotifyTarget::Leader]);
    let object = |items: Vec<(&str, V)>| {
        V::Object(
            items
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        )
    };
    let options = object(vec![
        ("pacing", object(vec![("enabled", V::Bool(false))])),
        (
            "idle_reminder",
            object(vec![
                ("enabled", V::Bool(true)),
                ("idle_hours", V::Number(N::Unsigned(1))),
            ]),
        ),
        ("block_on_exhausted", V::Bool(false)),
        ("weekly_step_percent", V::Number(N::Unsigned(50))),
        ("runtimes", V::Array(vec![V::String("runtime.r-1".into())])),
    ]);
    let actual = resolve_usage_settings(Some(&options)).unwrap();
    assert!(!actual.pacing.enabled);
    assert!(actual.idle_reminder.enabled);
    assert!(!actual.block_on_exhausted);
    assert_eq!(actual.idle_reminder.idle_hours, 1);
    assert_eq!(actual.weekly_step_percent, 50);
    assert_eq!(actual.runtimes, Some(vec!["runtime.r-1".into()]));
    let invalid = [
        (
            object(vec![("weekly_step_percent", V::Number(N::Unsigned(0)))]),
            "weekly_step_percent",
        ),
        (
            object(vec![("weekly_step_percent", V::Number(N::Unsigned(51)))]),
            "weekly_step_percent",
        ),
        (
            object(vec![(
                "pacing",
                object(vec![("enabled", V::String("false".into()))]),
            )]),
            "pacing.enabled",
        ),
        (
            object(vec![("pacing", object(vec![("unknown", V::Bool(true))]))]),
            "pacing.unknown",
        ),
        (
            object(vec![(
                "idle_reminder",
                object(vec![("repeat_hours", V::Number(N::Unsigned(0)))]),
            )]),
            "idle_reminder.repeat_hours",
        ),
        (
            object(vec![(
                "runtimes",
                V::Array(vec![V::String("bad/id".into())]),
            )]),
            "runtimes",
        ),
        (object(vec![("extra", V::Bool(true))]), "extra"),
    ];
    for (value, key) in invalid {
        let error = resolve_usage_settings(Some(&value)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("usage_limits_invalid".into()))
        );
        assert_eq!(error.details.get("key"), Some(&V::String(key.into())));
        assert!(error.message.contains(key));
    }
}
