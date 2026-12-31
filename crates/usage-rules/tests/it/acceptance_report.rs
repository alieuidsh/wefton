use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_check_records::{AlertDiff, AlertState, AlertWindowState};
use wefton_foundation::core_error::ErrorCode;
use wefton_usage_rules::aggregate::{FieldCounts, MoneyAmount};
use wefton_usage_rules::read_parse::ParsedWindow;
use wefton_usage_rules::report::{
    AccountingReceipt, AccountingReport, GroupBy, ObservationCompleteness, ReceiptObservation,
    ReceiptSet, ReportQuery, build_report,
};
use wefton_usage_rules::report::{check_exit_code, default_alert_step, prune_removed};

const KEY: &str = "openai.codex|default|weekly";

fn at(y: i64, m: i64, d: i64, h: u64, mi: u64, s: u64) -> SystemTime {
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    UNIX_EPOCH + Duration::from_secs(days as u64 * 86_400 + h * 3600 + mi * 60 + s)
}

fn reset0() -> SystemTime {
    at(2026, 10, 31, 7, 0, 0)
}

fn win(used: f64, resets: SystemTime) -> ParsedWindow {
    ParsedWindow {
        runtime: "openai.codex".into(),
        pool: "default".into(),
        window: "weekly".into(),
        remaining_percent: 100.0 - used,
        used_percent: used,
        resets_at: resets,
        limited: None,
        experimental: false,
        model_scope: None,
    }
}

fn empty_state() -> AlertState {
    AlertState {
        version: 1,
        windows: BTreeMap::new(),
    }
}

fn diff_usage(rows: &[ParsedWindow], state: &AlertState, step: u32) -> AlertDiff {
    let settings = wefton_usage_rules::pacing_settings::UsageSettings {
        check_minutes: 30,
        step_percent: 10,
        weekly_step_percent: 5,
        runtimes: None,
        block_on_exhausted: false,
        reset_countdown_hours: 0,
        fallback_turns_per_day: None,
        extra_spend_cents: None,
        idle_reminder: wefton_usage_rules::pacing_settings::IdleReminderSettings {
            enabled: false,
            idle_hours: 8,
            min_remaining_percent: 50,
            repeat_hours: 8,
            runtimes: None,
            notify: vec![],
        },
        pacing: wefton_usage_rules::pacing_settings::PacingSettings {
            enabled: true,
            reserve_percent_by_runtime: std::collections::BTreeMap::new(),
        },
        display_zone: None,
    };
    wefton_usage_rules::report::diff_usage(rows, state, &settings, Some(step))
}

fn first(used: f64, step: u32) -> AlertDiff {
    diff_usage(&[win(used, reset0())], &empty_state(), step)
}

fn saved(used: f64) -> AlertState {
    first(used, 10).state
}

fn entry(step: u32) -> AlertWindowState {
    AlertWindowState {
        resets_at: reset0(),
        used_percent: 0.0,
        step,
    }
}

fn state_of(keys: &[(&str, u32)]) -> AlertState {
    AlertState {
        version: 1,
        windows: keys
            .iter()
            .map(|(k, s)| (k.to_string(), entry(*s)))
            .collect(),
    }
}

fn runtimes(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn u2_default_alert_step_report() {
    assert_eq!(default_alert_step(), 10);
}

#[test]
fn u2_first_sighting_highest_step_report() {
    let out = first(35.0, 10);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![10, 20, 30]
    );
    assert!(
        out.alerts
            .iter()
            .all(|a| !a.critical && a.skipped.is_empty())
    );
}

#[test]
fn u2_first_sighting_5_percent_silent_report() {
    assert!(first(5.0, 10).alerts.is_empty());
}

#[test]
fn u2_repeat_silent_next_step_alerts_report() {
    let first = first(31.0, 10);
    assert_eq!(
        first.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![10, 20, 30]
    );
    assert!(
        first
            .alerts
            .iter()
            .all(|a| !a.critical && a.skipped.is_empty())
    );
    let state = first.state;
    let repeat = diff_usage(&[win(38.0, reset0())], &state, 10);
    assert!(repeat.alerts.is_empty());
    let next = diff_usage(&[win(41.0, reset0())], &state, 10);
    assert_eq!(next.alerts.len(), 1);
    assert_eq!(next.alerts[0].step, 40);
    assert!(next.alerts[0].skipped.is_empty());
    assert!(!next.alerts[0].critical);
}

#[test]
fn u2_ninety_is_critical_report() {
    let state = diff_usage(&[win(41.0, reset0())], &saved(31.0), 10).state;
    assert_eq!(state.windows[KEY].step, 40);
    let out = diff_usage(&[win(93.0, reset0())], &state, 10);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![50, 60, 70, 80, 90]
    );
    assert!(
        out.alerts
            .iter()
            .all(|a| a.skipped.is_empty() && a.critical == (a.step >= 90))
    );
}

#[test]
fn u2_later_reset_time_is_reset_report() {
    let later = at(2026, 11, 7, 7, 0, 0);
    let out = diff_usage(&[win(12.0, later)], &saved(55.0), 10);
    assert_eq!(out.resets.len(), 1);
    assert_eq!(out.resets[0].resets_at, later);
    let steps: Vec<u32> = out.alerts.iter().map(|a| a.step).collect();
    assert_eq!(steps, vec![10]);
    assert!(
        out.alerts
            .iter()
            .all(|a| !a.critical && a.skipped.is_empty())
    );
}

#[test]
fn u2_later_reset_same_usage_report() {
    let later = at(2026, 11, 7, 7, 0, 0);
    let out = diff_usage(&[win(55.0, later)], &saved(55.0), 10);
    assert_eq!(out.resets.len(), 1);
    assert_eq!(out.resets[0].resets_at, later);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![10, 20, 30, 40, 50]
    );
}

#[test]
fn u2_lower_usage_is_reset_report() {
    let out = diff_usage(&[win(3.0, reset0())], &saved(55.0), 10);
    assert_eq!(out.resets.len(), 1);
    assert!(out.alerts.is_empty());
}

#[test]
fn u2_small_reset_shift_not_reset_report() {
    let shifted = reset0() + Duration::from_secs(30);
    let out = diff_usage(&[win(55.0, shifted)], &saved(55.0), 10);
    assert!(out.resets.is_empty());
}

#[test]
fn u2_zero_percent_drift_quiet_report() {
    let mut state = first(0.0, 10).state;
    let drifts = [
        at(2026, 10, 31, 12, 0, 0),
        at(2026, 11, 1, 7, 0, 0),
        at(2026, 11, 8, 7, 0, 0),
    ];
    for resets in drifts {
        let out = diff_usage(&[win(0.0, resets)], &state, 10);
        assert!(out.resets.is_empty());
        assert!(out.alerts.is_empty());
        assert_eq!(out.state.windows[KEY].resets_at, resets);
        state = out.state;
    }
}

#[test]
fn u2_first_sighting_never_reset_report() {
    assert!(first(0.0, 10).resets.is_empty());
    assert!(first(40.0, 10).resets.is_empty());
}

#[test]
fn u2_real_reset_after_use_once_report() {
    let reset = diff_usage(&[win(0.0, at(2026, 11, 7, 7, 0, 0))], &saved(40.0), 10);
    assert_eq!(reset.resets.len(), 1);
    let again = diff_usage(&[win(0.0, at(2026, 11, 8, 7, 0, 0))], &reset.state, 10);
    assert!(again.resets.is_empty());
}

#[test]
fn u2_step_1_alerts_each_percent_report() {
    let out = first(2.0, 1);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(
        out.alerts
            .iter()
            .all(|a| a.skipped.is_empty() && a.critical == (a.step >= 90))
    );
}

#[test]
fn u2_step_5_lists_17_skipped_report() {
    let out = first(90.0, 5);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        (1..=18).map(|i| i * 5).collect::<Vec<_>>()
    );
    assert!(
        out.alerts
            .iter()
            .all(|a| a.skipped.is_empty() && a.critical == (a.step >= 90))
    );
}

#[test]
fn u2_step_1_at_100_skips_99_report() {
    let out = first(100.0, 1);
    assert_eq!(
        out.alerts.iter().map(|a| a.step).collect::<Vec<_>>(),
        (1..=100).collect::<Vec<_>>()
    );
    assert!(out.alerts[99].critical);
    assert!(
        out.alerts
            .iter()
            .all(|a| a.skipped.is_empty() && a.critical == (a.step >= 90))
    );
}

#[test]
fn u2_already_alerted_100_silent_report() {
    let state = first(100.0, 10).state;
    let out = diff_usage(&[win(100.0, reset0())], &state, 10);
    assert!(out.alerts.is_empty());
    assert!(out.resets.is_empty());
}

#[test]
fn u3_prune_removed_windows_report() {
    let state = state_of(&[("removed|p|w", 0), ("kept|p|w", 10)]);
    let out = prune_removed(&state, &runtimes(&["removed"]));
    assert_eq!(out.windows.len(), 1);
    assert_eq!(out.windows["kept|p|w"].step, 10);
}

#[test]
fn u3_prune_two_removed_runtimes_report() {
    let state = state_of(&[
        ("retired|pool|week", 10),
        ("removed|pool|week", 20),
        ("kept|pool|week", 30),
    ]);
    let out = prune_removed(&state, &runtimes(&["retired", "removed"]));
    let keys: Vec<&String> = out.windows.keys().collect();
    assert_eq!(keys, vec!["kept|pool|week"]);
}

#[test]
fn u3_prune_exact_runtime_match_report() {
    let state = state_of(&[("example.other|p|w", 10), ("example|p|w", 20)]);
    let out = prune_removed(&state, &runtimes(&["example"]));
    let keys: Vec<&String> = out.windows.keys().collect();
    assert_eq!(keys, vec!["example.other|p|w"]);
}

#[test]
fn u2_exit_all_clear_report() {
    assert_eq!(check_exit_code(false, false, false), 0);
}

#[test]
fn u2_exit_new_alerts_report() {
    assert_eq!(check_exit_code(false, true, false), 3);
}

#[test]
fn u2_exit_query_failed_report() {
    assert_eq!(check_exit_code(false, false, true), 1);
}

#[test]
fn u2_exit_pending_storage_report() {
    assert_eq!(check_exit_code(true, false, false), 1);
}

#[test]
fn u2_exit_pending_beats_alerts_report() {
    assert_eq!(check_exit_code(true, true, false), 1);
}

#[test]
fn u2_exit_alerts_beat_query_failure_report() {
    assert_eq!(check_exit_code(false, true, true), 3);
}

#[test]
fn extra_nan_usage_silent_report() {
    assert!(first(f64::NAN, 10).alerts.is_empty());
}

#[test]
fn extra_negative_usage_silent_report() {
    assert!(first(-5.0, 10).alerts.is_empty());
}

#[test]
fn extra_duplicate_window_key_report() {
    let out = diff_usage(
        &[win(10.0, reset0()), win(50.0, reset0())],
        &empty_state(),
        10,
    );
    assert_eq!(out.state.windows[KEY].used_percent, 50.0);
}

#[test]
fn extra_empty_rows_and_empty_removed_report() {
    let out = diff_usage(&[], &saved(40.0), 10);
    assert!(out.alerts.is_empty() && out.resets.is_empty() && out.state.windows.is_empty());
    let state = state_of(&[("kept|p|w", 10)]);
    assert_eq!(prune_removed(&state, &[]).windows.len(), 1);
    assert!(
        prune_removed(&empty_state(), &runtimes(&["x"]))
            .windows
            .is_empty()
    );
}

#[test]
fn extra_other_window_key_first_sighting_report() {
    let out = diff_usage(&[win(35.0, reset0())], &state_of(&[("other|p|w", 10)]), 10);
    assert_eq!(out.alerts.len(), 3);
    assert!(out.resets.is_empty());
}

#[test]
fn extra_prune_duplicate_and_nonascii_removed_report() {
    let state = state_of(&[("é-rt|p|w", 1), ("kept|p|w", 2)]);
    let out = prune_removed(&state, &runtimes(&["é-rt", "é-rt"]));
    let keys: Vec<&String> = out.windows.keys().collect();
    assert_eq!(keys, vec!["kept|p|w"]);
}

#[test]
fn extra_zero_step_report() {
    let out = first(2.0, 0);
    assert!(out.alerts.is_empty());
}

const ESTIMATE: &str = "cli_calculated_estimate";
const UNKNOWN_BASIS: &str = "reported_amount_unknown_basis";

fn started() -> SystemTime {
    at(2026, 10, 31, 23, 59, 0)
}

fn counts(input: Option<&str>, total: Option<&str>) -> FieldCounts {
    FieldCounts {
        requests: None,
        reasoning: None,
        input: input.map(String::from),
        estimated_input: false,
        estimated_output: false,
        estimated_cache_read: false,
        estimated_cache_write: false,
        estimated_total: false,
        estimated_requests: false,
        estimated_reasoning: false,

        output: None,
        cache_read: None,
        cache_write: None,
        total: total.map(String::from),
    }
}

fn money(basis: &str) -> MoneyAmount {
    MoneyAmount {
        currency: "USD".into(),
        unit: "unit".into(),
        basis: basis.into(),
        amount: "0.0000000001".into(),
    }
}

fn obs(scope: &str, counts: FieldCounts, model: Option<&str>) -> ReceiptObservation {
    ReceiptObservation {
        contract_id: "c1".into(),
        key: "k".into(),
        scope: scope.into(),
        kind: "usage".into(),
        counts,
        money: Vec::new(),
        model: model.map(String::from),
        provider: None,
        day: None,
        completeness: ObservationCompleteness::CompleteForDeclaredScope,
        reasons: Vec::new(),
    }
}

fn receipt(
    id: &str,
    task: Option<&str>,
    contributors: &[&str],
    open: bool,
    observations: Vec<ReceiptObservation>,
) -> AccountingReceipt {
    AccountingReceipt {
        project_id: "p".into(),
        attempt_id: id.into(),
        agent_id: "agent".into(),
        task_id: task.map(String::from),
        run_id: None,
        runtime: "rt".into(),
        started_at: started(),
        ended_at: if open { None } else { Some(started()) },
        revision: 1,
        contributors: runtimes(contributors),
        reasons: Vec::new(),
        observations,
    }
}

fn set(receipts: Vec<AccountingReceipt>) -> ReceiptSet {
    ReceiptSet {
        receipts,
        collection_started_at: None,
        retention_cutoff: None,
        diagnostics: Vec::new(),
    }
}

fn query() -> ReportQuery {
    ReportQuery {
        project_id: "p".into(),
        from: None,
        to: None,
        group_by: GroupBy::Agent,
        agent_id: None,
        task_id: None,
        run_id: None,
        runtime: None,
        model: None,
        cost_basis: None,
        offset: 0,
        limit: 100,
    }
}

fn twelve() -> FieldCounts {
    counts(Some("12"), Some("12"))
}

fn fixture() -> ReceiptSet {
    set(vec![
        receipt(
            "one",
            Some("t"),
            &[],
            false,
            vec![obs("attempt", twelve(), None)],
        ),
        receipt(
            "two",
            Some("t"),
            &["other"],
            false,
            vec![obs("attempt", twelve(), None)],
        ),
        receipt("three", None, &[], true, Vec::new()),
        receipt(
            "four",
            None,
            &[],
            false,
            vec![obs("session", counts(None, Some("90")), None)],
        ),
    ])
}

fn month_query() -> ReportQuery {
    ReportQuery {
        from: Some(at(2026, 10, 1, 0, 0, 0)),
        to: Some(at(2026, 11, 1, 0, 0, 0)),
        group_by: GroupBy::Task,
        ..query()
    }
}

fn report(input: &ReceiptSet, q: &ReportQuery) -> AccountingReport {
    match build_report(input, q, at(2026, 11, 2, 0, 0, 0)) {
        Ok(r) => r,
        Err(e) => panic!("build_report refused: {e:?}"),
    }
}

fn refusal(input: &ReceiptSet, q: &ReportQuery) -> Option<ErrorCode> {
    build_report(input, q, at(2026, 11, 2, 0, 0, 0))
        .err()
        .map(|e| e.code)
}

fn shared_money_set() -> ReceiptSet {
    let mut o = obs("attempt", twelve(), Some("m1"));
    o.money = vec![money(ESTIMATE)];
    set(vec![receipt("s", Some("t"), &["other"], false, vec![o])])
}

#[test]
fn u6_totals_and_excluded_scope_report() {
    let r = report(&fixture(), &month_query());
    assert_eq!(r.totals.counts.total.as_deref(), Some("24"));
    assert_eq!(r.excluded_scope_measurements.len(), 1);
    assert_eq!(
        r.excluded_scope_measurements[0].counts.total.as_deref(),
        Some("90")
    );
}

#[test]
fn u6_attempt_counts_report() {
    let r = report(&fixture(), &month_query());
    assert_eq!(r.attempts.total, 4);
    assert_eq!(r.attempts.observed, 2);
    assert_eq!(r.attempts.partial, 0);
    assert_eq!(r.attempts.unknown, 2);
    assert_eq!(r.attempts.open, 1);
}

#[test]
fn u6_shared_tasks_report() {
    let r = report(&fixture(), &month_query());
    assert_eq!(r.shared_tasks.sums.counts.total.as_deref(), Some("12"));
    assert_eq!(r.shared_tasks.attempts, 1);
    let group = r.groups.iter().find(|g| g.key == "shared_tasks");
    assert_eq!(group.map(|g| g.attempts), Some(1));
}

#[test]
fn u6_task_filter_report() {
    let q = ReportQuery {
        task_id: Some("t".into()),
        ..query()
    };
    let r = report(&fixture(), &q);
    assert_eq!(r.totals.counts.total.as_deref(), Some("12"));
    assert_eq!(r.shared_tasks.attempts, 1);
    assert_eq!(r.shared_tasks.sums.counts.total.as_deref(), Some("12"));
}

#[test]
fn u6_interval_from_excludes_start_before_report() {
    let q = ReportQuery {
        from: Some(at(2026, 11, 1, 0, 0, 0)),
        ..query()
    };
    assert_eq!(report(&fixture(), &q).attempts.total, 0);
}

#[test]
fn u6_cross_basis_money_report() {
    let mut a = obs("attempt", counts(None, None), None);
    a.money = vec![money(ESTIMATE)];
    let mut b = obs("attempt", counts(None, None), None);
    b.money = vec![money(UNKNOWN_BASIS)];
    let input = set(vec![
        receipt("a", None, &[], false, vec![a]),
        receipt("b", None, &[], false, vec![b]),
    ]);
    let r = report(&input, &query());
    assert_eq!(r.totals.money.len(), 2);
    assert_eq!(r.totals.money[0].amount, "0.0000000001");
    assert_eq!(r.totals.money[0].basis, ESTIMATE);
    assert!(r.totals.money[0].estimated);
    assert_eq!(r.totals.money[1].basis, UNKNOWN_BASIS);
    assert_eq!(r.totals.money[1].amount, "0.0000000001");
}

#[test]
fn u6_nulls_and_pagination_report() {
    let input = set(vec![
        receipt("x", None, &[], false, Vec::new()),
        receipt(
            "y",
            None,
            &[],
            false,
            vec![obs("attempt", counts(Some("5"), None), None)],
        ),
    ]);
    let paged = ReportQuery {
        limit: 1,
        ..query()
    };
    let r = report(&input, &paged);
    assert_eq!(r.next_offset, Some(1));
    assert_eq!(r.details.len(), 1);
    assert_eq!(r.totals.counts.cache_read, None);
    let none = ReportQuery {
        run_id: Some("other".into()),
        ..query()
    };
    assert_eq!(report(&input, &none).attempts.total, 0);
}

#[test]
fn u6_history_expired_report() {
    let mut input = fixture();
    input.retention_cutoff = Some(at(2026, 10, 1, 0, 0, 0));
    let ok = ReportQuery {
        from: Some(at(2026, 10, 1, 0, 0, 0)),
        ..query()
    };
    assert!(build_report(&input, &ok, at(2026, 11, 2, 0, 0, 0)).is_ok());
    let old = ReportQuery {
        from: Some(at(2026, 9, 1, 0, 0, 0)),
        ..query()
    };
    assert_eq!(refusal(&input, &old), Some(ErrorCode::InvalidInput));
}

#[test]
fn u6_interval_invalid_report() {
    let ok = ReportQuery {
        from: Some(at(2026, 11, 1, 0, 0, 0)),
        to: Some(at(2026, 12, 1, 0, 0, 0)),
        ..query()
    };
    assert!(build_report(&fixture(), &ok, at(2026, 11, 2, 0, 0, 0)).is_ok());
    let bad = ReportQuery {
        to: Some(at(2026, 10, 1, 0, 0, 0)),
        ..ok
    };
    assert_eq!(refusal(&fixture(), &bad), Some(ErrorCode::InvalidInput));
}

#[test]
fn u6_page_invalid_limit_zero_report() {
    assert!(build_report(&fixture(), &query(), at(2026, 11, 2, 0, 0, 0)).is_ok());
    let bad = ReportQuery {
        limit: 0,
        ..query()
    };
    assert_eq!(refusal(&fixture(), &bad), Some(ErrorCode::InvalidInput));
}

#[test]
fn u6_cost_basis_filter_shared_report() {
    let input = shared_money_set();
    let control = report(&input, &query());
    assert_eq!(control.shared_tasks.sums.money.len(), 1);
    let q = ReportQuery {
        cost_basis: Some("provider_reported_charge".into()),
        ..query()
    };
    let r = report(&input, &q);
    assert!(r.shared_tasks.sums.money.is_empty());
    assert!(r.totals.money.is_empty());
}

#[test]
fn u6_model_filter_shared_report() {
    let input = shared_money_set();
    let control = ReportQuery {
        model: Some("m1".into()),
        ..query()
    };
    assert_eq!(
        report(&input, &control)
            .shared_tasks
            .sums
            .counts
            .total
            .as_deref(),
        Some("12")
    );
    let q = ReportQuery {
        model: Some("other-model".into()),
        ..query()
    };
    let result = report(&input, &q);
    assert_eq!(result.attempts.total, 0);
    assert!(result.details.is_empty());
    assert_eq!(result.shared_tasks.attempts, 0);
    assert_eq!(result.totals.counts.total, None);
    assert_eq!(result.shared_tasks.sums.counts.total, None);
}

#[test]
fn u6_from_inclusive_to_exclusive_report() {
    let mut at_from = receipt("from", None, &[], false, Vec::new());
    at_from.started_at = at(2026, 10, 1, 0, 0, 0);
    let mut at_to = receipt("to", None, &[], false, Vec::new());
    at_to.started_at = at(2026, 11, 1, 0, 0, 0);
    let r = report(&set(vec![at_from, at_to]), &month_query());
    assert_eq!(r.attempts.total, 1);
    assert_eq!(r.details[0].attempt_id, "from");
}

#[test]
fn u6_group_by_day_utc_report() {
    let q = ReportQuery {
        group_by: GroupBy::Day,
        ..query()
    };
    let r = report(&fixture(), &q);
    assert_eq!(r.groups.len(), 1);
    assert_eq!(r.groups[0].key, "2026-10-31");
}

#[test]
fn u6_missing_reasons_and_incomplete_report() {
    let r = report(&fixture(), &month_query());
    let want: BTreeMap<String, u64> = [("usage_unavailable", 2), ("attempt_open", 1)]
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    assert_eq!(r.missing_reasons, want);
    assert!(r.incomplete);
}

#[test]
fn u6_report_constants_report() {
    let r = report(&fixture(), &month_query());
    assert_eq!(r.query_started_at, at(2026, 11, 2, 0, 0, 0));
    assert_eq!(r.schema_version, 1);
    assert_eq!(r.booking_basis, "attempt_start");
    assert_eq!(r.collection_continuity, "enable_disable_epochs_not_tracked");
    assert_eq!(r.snapshot, "individually_atomic_receipts");
}

#[test]
fn report_groups_turns_by_serving_provider() {
    fn served(provider: &str, model: &str, input: &str, requests: &str) -> ReceiptObservation {
        ReceiptObservation {
            contract_id: "c1".into(),
            key: format!("turn:t-{provider}"),
            scope: "attempt".into(),
            kind: "usage".into(),
            counts: FieldCounts {
                input: Some(input.into()),
                output: Some("2".into()),
                cache_read: None,
                cache_write: None,
                total: None,
                requests: Some(requests.into()),
                reasoning: None,
                estimated_input: false,
                estimated_output: false,
                estimated_cache_read: false,
                estimated_cache_write: false,
                estimated_total: false,
                estimated_requests: false,
                estimated_reasoning: false,
            },
            money: Vec::new(),
            model: Some(model.into()),
            provider: Some(provider.into()),
            day: None,
            completeness: ObservationCompleteness::CompleteForDeclaredScope,
            reasons: Vec::new(),
        }
    }
    let input = set(vec![
        receipt("one", None, &[], false, vec![served("a", "m", "10", "3")]),
        receipt(
            "two",
            None,
            &[],
            false,
            vec![served("b", "m", "5", "1"), served("a", "m", "7", "2")],
        ),
    ]);
    let q = ReportQuery {
        group_by: GroupBy::Provider,
        ..query()
    };
    let r = report(&input, &q);
    assert_eq!(r.groups.len(), 2);
    assert_eq!(r.groups[0].key, "a");
    assert_eq!(r.groups[0].sums.counts.input.as_deref(), Some("17"));
    assert_eq!(r.groups[0].sums.counts.requests.as_deref(), Some("5"));
    assert_eq!(r.groups[1].key, "b");
    assert_eq!(r.groups[1].sums.counts.input.as_deref(), Some("5"));
    assert_eq!(r.groups[1].sums.counts.requests.as_deref(), Some("1"));
}
