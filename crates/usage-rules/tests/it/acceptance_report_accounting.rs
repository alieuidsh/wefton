use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::ErrorCode;
use wefton_usage_rules::aggregate::{FieldCounts, MoneyAmount};
use wefton_usage_rules::report::{
    AccountingReceipt, AccountingReport, GroupBy, ObservationCompleteness, ReceiptObservation,
    ReceiptSet, ReportQuery, build_report,
};

const ESTIMATE: &str = "cli_calculated_estimate";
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

fn runtimes(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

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

#[test]
fn extra_november_interval_ok_report() {
    let mut nov = receipt(
        "nov",
        None,
        &[],
        false,
        vec![obs("attempt", twelve(), None)],
    );
    nov.started_at = at(2026, 11, 15, 12, 0, 0);
    nov.ended_at = Some(nov.started_at);
    let ok = ReportQuery {
        from: Some(at(2026, 11, 1, 0, 0, 0)),
        to: Some(at(2026, 12, 1, 0, 0, 0)),
        ..query()
    };
    let report = build_report(&set(vec![nov]), &ok, at(2026, 11, 2, 0, 0, 0)).unwrap();
    assert_eq!(report.attempts.total, 1);
}

fn shared_money_set() -> ReceiptSet {
    let mut o = obs("attempt", twelve(), Some("m1"));
    o.money = vec![money(ESTIMATE)];
    set(vec![receipt("s", Some("t"), &["other"], false, vec![o])])
}

#[test]
fn extra_empty_receipts_report() {
    let r = report(&set(Vec::new()), &query());
    assert_eq!(r.attempts.total, 0);
    assert!(r.incomplete);
    assert!(r.diagnostics.iter().any(|d| d == "collection_not_started"));
    assert!(r.groups.is_empty());
    assert_eq!(r.next_offset, None);
}

#[test]
fn extra_limit_cap_report() {
    let at_cap = ReportQuery {
        limit: 1000,
        ..query()
    };
    assert!(build_report(&fixture(), &at_cap, at(2026, 11, 2, 0, 0, 0)).is_ok());
    let below = ReportQuery {
        limit: 999,
        ..query()
    };
    assert!(build_report(&fixture(), &below, at(2026, 11, 2, 0, 0, 0)).is_ok());
    let above = ReportQuery {
        limit: 1001,
        ..query()
    };
    assert_eq!(refusal(&fixture(), &above), Some(ErrorCode::InvalidInput));
}

#[test]
fn extra_cost_basis_alias_report() {
    let input = shared_money_set();
    let q = ReportQuery {
        cost_basis: Some("cli-estimate".into()),
        ..query()
    };
    let selected = report(&input, &q);
    assert_eq!(selected.totals.money.len(), 1);
    assert_eq!(selected.totals.money[0].basis, ESTIMATE);
    assert_eq!(selected.groups[0].sums.money, selected.totals.money);
}

#[test]
fn extra_offset_past_end_report() {
    let q = ReportQuery {
        offset: 10,
        ..query()
    };
    let r = report(&fixture(), &q);
    assert!(r.details.is_empty());
    assert_eq!(r.next_offset, None);
    assert_eq!(r.attempts.total, 4);
    let first = report(&fixture(), &query());
    assert_eq!(r.totals, first.totals);
    assert_eq!(r.groups, first.groups);
}

#[test]
fn extra_project_id_filter_report() {
    let mut other = receipt("o", None, &[], false, vec![obs("attempt", twelve(), None)]);
    other.project_id = "other".into();
    let input = set(vec![
        receipt("p", None, &[], false, vec![obs("attempt", twelve(), None)]),
        other,
    ]);
    assert_eq!(report(&input, &query()).attempts.total, 1);
    assert_eq!(report(&input, &query()).details[0].attempt_id, "p");
}

#[test]
fn extra_empty_project_id_filter_report() {
    let input = set(vec![receipt(
        "p",
        None,
        &[],
        false,
        vec![obs("attempt", twelve(), None)],
    )]);
    let q = ReportQuery {
        project_id: String::new(),
        ..query()
    };
    assert_eq!(report(&input, &q).attempts.total, 0);
}

#[test]
fn extra_day_pre_epoch_report() {
    let mut pre = receipt(
        "pre",
        None,
        &[],
        false,
        vec![obs("attempt", twelve(), None)],
    );
    pre.started_at = UNIX_EPOCH - Duration::from_millis(1);
    let q = ReportQuery {
        group_by: GroupBy::Day,
        ..query()
    };
    assert_eq!(report(&set(vec![pre]), &q).groups[0].key, "1969-12-31");
}

#[test]
fn extra_agent_runtime_run_task_filters_report() {
    let mut with_run = receipt(
        "r1",
        Some("t"),
        &[],
        false,
        vec![
            obs("attempt", twelve(), Some("first")),
            obs("attempt", twelve(), Some("second")),
        ],
    );
    with_run.run_id = Some("run-1".into());
    let input = set(vec![with_run, receipt("r2", None, &[], false, Vec::new())]);
    let total = |q: ReportQuery| report(&input, &q).attempts.total;
    assert_eq!(total(query()), 2);
    let agent = |name: &str| ReportQuery {
        agent_id: Some(name.into()),
        ..query()
    };
    assert_eq!(total(agent("agent")), 2);
    assert_eq!(total(agent("nobody")), 0);
    let runtime = |name: &str| ReportQuery {
        runtime: Some(name.into()),
        ..query()
    };
    assert_eq!(total(runtime("rt")), 2);
    assert_eq!(total(runtime("zz")), 0);
    let run = ReportQuery {
        run_id: Some("run-1".into()),
        ..query()
    };
    let combined = ReportQuery {
        agent_id: Some("agent".into()),
        task_id: Some("t".into()),
        runtime: Some("rt".into()),
        model: Some("second".into()),
        ..run.clone()
    };
    let selected = report(&input, &combined);
    assert_eq!(selected.attempts.total, 1);
    assert_eq!(selected.details[0].observations.len(), 1);
    assert_eq!(
        selected.details[0].observations[0].model.as_deref(),
        Some("second")
    );
    assert_eq!(selected.totals.counts.total.as_deref(), Some("12"));
    assert_eq!(
        total(ReportQuery {
            model: Some("other".into()),
            ..combined
        }),
        0
    );
    assert_eq!(total(run), 1);
    let unknown_run = ReportQuery {
        run_id: Some("none".into()),
        ..query()
    };
    assert_eq!(total(unknown_run), 0);
    let task = ReportQuery {
        task_id: Some("zzz".into()),
        ..query()
    };
    assert_eq!(total(task), 0);
}

#[test]
fn extra_retention_cutoff_bounds_report() {
    let mut input = fixture();
    input.retention_cutoff = Some(at(2026, 10, 1, 0, 0, 0));
    let now = at(2026, 11, 2, 0, 0, 0);
    let from = |h: i64, mi: u64, s: u64| ReportQuery {
        from: Some(at(2026, 10, h, 0, mi, s)),
        ..query()
    };
    assert!(build_report(&input, &from(1, 0, 0), now).is_ok());
    assert!(build_report(&input, &from(1, 0, 1), now).is_ok());
    let below = ReportQuery {
        from: Some(at(2026, 9, 30, 23, 59, 59)),
        ..query()
    };
    assert_eq!(refusal(&input, &below), Some(ErrorCode::InvalidInput));
}

#[test]
fn extra_partial_measured_report() {
    let mut observation = obs("attempt", twelve(), None);
    observation.completeness = ObservationCompleteness::Partial;
    let r = report(
        &set(vec![receipt("a", None, &[], false, vec![observation])]),
        &query(),
    );
    assert_eq!(
        (r.attempts.observed, r.attempts.partial, r.attempts.unknown),
        (1, 1, 0)
    );
}

#[test]
fn extra_non_attempt_scope_report() {
    let input = set(vec![receipt(
        "a",
        None,
        &[],
        false,
        vec![obs("other", counts(None, Some("90")), None)],
    )]);
    let r = report(&input, &query());
    assert_eq!(r.totals.counts.total, None);
    assert_eq!(r.excluded_scope_measurements.len(), 1);
}

#[test]
fn extra_empty_task_filter_report() {
    let q = ReportQuery {
        task_id: Some(String::new()),
        ..query()
    };
    assert_eq!(report(&fixture(), &q).attempts.total, 0);
}

#[test]
fn extra_retention_at_cutoff_report() {
    let mut input = fixture();
    input.retention_cutoff = Some(at(2026, 10, 1, 0, 0, 0));
    let q = ReportQuery {
        from: input.retention_cutoff,
        ..query()
    };
    assert_eq!(report(&input, &q).attempts.total, 4);
}

#[test]
fn extra_unfiltered_money_bases_report() {
    let mut a = obs("attempt", counts(None, None), None);
    a.money = vec![money(ESTIMATE)];
    let mut b = obs("attempt", counts(None, None), None);
    b.money = vec![money("reported_amount_unknown_basis")];
    let input = set(vec![
        receipt("a", None, &[], false, vec![a]),
        receipt("b", None, &[], false, vec![b]),
    ]);
    let result = report(&input, &query());
    assert_eq!(
        result
            .totals
            .money
            .iter()
            .map(|m| m.basis.as_str())
            .collect::<Vec<_>>(),
        vec![ESTIMATE, "reported_amount_unknown_basis"]
    );
}

#[test]
fn extra_missing_group_keys_report() {
    let input = set(vec![receipt("a", None, &[], false, Vec::new())]);
    for group_by in [GroupBy::Run, GroupBy::Model] {
        let q = ReportQuery {
            group_by,
            ..query()
        };
        assert_eq!(report(&input, &q).groups[0].key, "unknown");
    }
}

#[test]
fn extra_placeholder_totals_report() {
    let r = report(&fixture(), &month_query_for_test());
    assert_eq!(r.totals.missing_measurements.total, 0);
    let q = ReportQuery {
        model: Some("other".into()),
        ..query()
    };
    let filtered = report(&fixture(), &q);
    assert_eq!(filtered.totals.missing_measurements.total, 0);
    assert_eq!(filtered.totals.counts.total, None);
}

fn month_query_for_test() -> ReportQuery {
    ReportQuery {
        from: Some(at(2026, 10, 1, 0, 0, 0)),
        to: Some(at(2026, 11, 1, 0, 0, 0)),
        ..query()
    }
}

#[test]
fn extra_receipt_order_report() {
    let input = set(vec![
        receipt("z", None, &[], false, Vec::new()),
        receipt("a", None, &[], false, Vec::new()),
    ]);
    let q = ReportQuery {
        limit: 1,
        ..query()
    };
    let r = report(&input, &q);
    assert_eq!(r.details[0].attempt_id, "z");
    assert_eq!(r.revisions[0].attempt_id, "z");
}

#[test]
fn extra_text_filters_report() {
    let input = shared_money_set();
    for value in ["", "  ", "週"] {
        for q in [
            ReportQuery {
                task_id: Some(value.into()),
                ..query()
            },
            ReportQuery {
                run_id: Some(value.into()),
                ..query()
            },
            ReportQuery {
                agent_id: Some(value.into()),
                ..query()
            },
            ReportQuery {
                runtime: Some(value.into()),
                ..query()
            },
        ] {
            assert_eq!(report(&input, &q).attempts.total, 0);
        }
        let model = ReportQuery {
            model: Some(value.into()),
            ..query()
        };
        assert_eq!(report(&input, &model).totals.counts.total, None);
        let basis = ReportQuery {
            cost_basis: Some(value.into()),
            ..query()
        };
        assert!(report(&input, &basis).totals.money.is_empty());
    }
}
