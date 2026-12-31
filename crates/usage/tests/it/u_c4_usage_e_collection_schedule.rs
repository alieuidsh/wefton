use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_usage::collection_schedule::{
    AfterTurnStart, CollectionTrigger, check_is_stale, collection_enabled,
};

fn fixture_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_761_464_400)
}

fn trigger_name(trigger: &CollectionTrigger) -> &'static str {
    match trigger {
        CollectionTrigger::AfterTurn => "AfterTurn",
        CollectionTrigger::RunnerTimer => "RunnerTimer",
        CollectionTrigger::MaintenancePass => "MaintenancePass",
    }
}

fn after_turn_start_name(start: &AfterTurnStart) -> &'static str {
    match start {
        AfterTurnStart::Started => "Started",
        AfterTurnStart::Off => "Off",
        AfterTurnStart::NoSandbox => "NoSandbox",
        AfterTurnStart::NoLogin => "NoLogin",
        AfterTurnStart::Fresh => "Fresh",
        AfterTurnStart::Error => "Error",
    }
}

#[test]
fn s163_collection_enabled_zero_is_off() {
    assert!(!collection_enabled(0));
}

#[test]
fn s163_collection_enabled_default_30_is_on() {
    assert!(collection_enabled(30));
}

#[test]
fn u3_check_is_stale_when_never_checked() {
    let now = fixture_now();
    assert!(check_is_stale(None, 30, now));
}

#[test]
fn u3_check_is_stale_false_at_29_minutes() {
    let now = fixture_now();
    let checked = now - Duration::from_secs(29 * 60);
    assert!(!check_is_stale(Some(checked), 30, now));
}

#[test]
fn u3_check_is_stale_true_at_31_minutes() {
    let now = fixture_now();
    let checked = now - Duration::from_secs(31 * 60);
    assert!(check_is_stale(Some(checked), 30, now));
}

#[test]
fn u3_check_is_stale_true_at_exactly_check_minutes() {
    let now = fixture_now();
    let checked = now - Duration::from_secs(30 * 60);
    assert!(check_is_stale(Some(checked), 30, now));
}

#[test]
fn collection_trigger_has_three_retained_variants() {
    let names = [
        trigger_name(&CollectionTrigger::AfterTurn),
        trigger_name(&CollectionTrigger::RunnerTimer),
        trigger_name(&CollectionTrigger::MaintenancePass),
    ];
    assert_eq!(names, ["AfterTurn", "RunnerTimer", "MaintenancePass"]);
}

#[test]
fn after_turn_start_has_six_outcomes() {
    let names = [
        after_turn_start_name(&AfterTurnStart::Started),
        after_turn_start_name(&AfterTurnStart::Off),
        after_turn_start_name(&AfterTurnStart::NoSandbox),
        after_turn_start_name(&AfterTurnStart::NoLogin),
        after_turn_start_name(&AfterTurnStart::Fresh),
        after_turn_start_name(&AfterTurnStart::Error),
    ];
    assert_eq!(
        names,
        ["Started", "Off", "NoSandbox", "NoLogin", "Fresh", "Error"]
    );
}

#[test]
fn u3_check_is_stale_compares_age_in_minutes() {
    let now = fixture_now();
    let checked = now - Duration::from_secs(10 * 60);
    assert!(!check_is_stale(Some(checked), 30, now));
    assert!(check_is_stale(Some(checked), 5, now));
}

#[test]
fn u3_check_is_stale_epoch_checked_is_stale() {
    let now = fixture_now();
    assert!(check_is_stale(Some(UNIX_EPOCH), 30, now));
}

#[test]
fn u3_check_is_stale_pre_epoch_checked_is_stale() {
    let now = fixture_now();
    let checked = UNIX_EPOCH - Duration::from_secs(60 * 60);
    assert!(check_is_stale(Some(checked), 30, now));
}

#[test]
fn u3_check_is_stale_zero_elapsed_is_fresh() {
    assert!(!check_is_stale(Some(UNIX_EPOCH), 30, UNIX_EPOCH));
}

#[test]
fn u3_check_is_stale_zero_minutes_is_stale() {
    let now = fixture_now();
    assert!(check_is_stale(Some(now), 0, now));
}

#[test]
fn u3_check_is_stale_clock_behind_is_fresh() {
    let now = fixture_now();
    let checked = now + Duration::from_secs(60);
    assert!(!check_is_stale(Some(checked), 30, now));
}
