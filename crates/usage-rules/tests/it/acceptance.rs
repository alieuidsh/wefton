use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadingCompleteness, ReadingValidity,
    ResetSemantics, TokenCounters, UsageSourceEvidence,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_usage_rules::aggregate::{
    AttributedTurn, AttributionInterval, AttributionShare, FieldCounts, KeyedRow, MeasuredRow,
    MoneyAmount, TaskAllocation, WindowAttribution, add_decimal, approx_percent_total,
    attribute_increase, group_sums, sum_rows, task_allocation, token_totals,
};

const ESTIMATE: &str = "cli_calculated_estimate";
const UNKNOWN_BASIS: &str = "reported_amount_unknown_basis";

fn t(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn code<T>(result: Result<T, WeftonError>) -> Option<ErrorCode> {
    result.err().map(|e| e.code)
}

fn s(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn counts(
    input: Option<&str>,
    output: Option<&str>,
    cache_read: Option<&str>,
    total: Option<&str>,
) -> FieldCounts {
    FieldCounts {
        input: input.map(String::from),
        output: output.map(String::from),
        cache_read: cache_read.map(String::from),
        cache_write: None,
        total: total.map(String::from),
        requests: None,
        reasoning: None,
        estimated_input: false,
        estimated_output: false,
        estimated_cache_read: false,
        estimated_cache_write: false,
        estimated_total: false,
        estimated_requests: false,
        estimated_reasoning: false,
    }
}

fn row(input: Option<&str>, output: Option<&str>, total: Option<&str>) -> MeasuredRow {
    MeasuredRow {
        counts: counts(input, output, None, total),
        money: Vec::new(),
    }
}

fn money(currency: &str, unit: &str, basis: &str, amount: &str) -> MoneyAmount {
    MoneyAmount {
        currency: currency.into(),
        unit: unit.into(),
        basis: basis.into(),
        amount: amount.into(),
    }
}

fn money_row(items: Vec<MoneyAmount>) -> MeasuredRow {
    MeasuredRow {
        counts: counts(None, None, None, None),
        money: items,
    }
}

fn keyed(key: &str, attempt: &str, row: MeasuredRow) -> KeyedRow {
    KeyedRow {
        key: key.into(),
        attempt_id: attempt.into(),
        row,
    }
}

fn tc(i: Option<u64>, o: Option<u64>, cr: Option<u64>, cw: Option<u64>) -> TokenCounters {
    TokenCounters {
        input_count: i,
        output_count: o,
        cache_read_count: cr,
        cache_write_count: cw,
        total_count: None,
    }
}

fn reading(used: Option<f64>, reset: Option<SystemTime>) -> QuotaReading {
    QuotaReading {
        quota: QuotaIdentity {
            project_id: "p".into(),
            runtime_or_route_id: "rt-a".into(),
            opaque_source_id: "s1".into(),
            pool: "pool-a".into(),
            window: "short".into(),
            model_scope: None,
        },
        record_id: "r".into(),
        sequence: 1,
        observed_at_utc: t(1000),
        used_percent: used,
        remaining_percent: None,
        reset_at_utc: reset,
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: "e1".into(),
        source_evidence: UsageSourceEvidence {
            source_id: "s1".into(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: Vec::new(),
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

fn turn(
    agent: Option<&str>,
    task: Option<&str>,
    at: u64,
    i: Option<u64>,
    o: Option<u64>,
) -> AttributedTurn {
    AttributedTurn {
        agent_id: agent.map(String::from),
        task_id: task.map(String::from),
        ended_at: t(at),
        input_count: i,
        output_count: o,
    }
}

fn iv(from: u64, to: u64) -> AttributionInterval {
    AttributionInterval {
        from: t(from),
        to: t(to),
    }
}

fn pair(prev: Option<f64>, cur: Option<f64>) -> (QuotaReading, QuotaReading) {
    (reading(prev, Some(t(9000))), reading(cur, Some(t(9000))))
}

fn attr(turns: &[AttributedTurn]) -> Option<WindowAttribution> {
    let (p, c) = pair(Some(10.0), Some(30.0));
    attribute_increase(&p, &c, &iv(1000, 2000), turns)
}

fn share_of<'a>(shares: &'a [AttributionShare], key: &str) -> Option<&'a AttributionShare> {
    shares.iter().find(|x| x.key.as_deref() == Some(key))
}

fn share(key: &str, pct: f64) -> AttributionShare {
    AttributionShare {
        key: s(key),
        approx_percent: pct,
        estimated_by: None,
    }
}

fn is_task(result: &TaskAllocation, want: &str) -> bool {
    matches!(result, TaskAllocation::Task(t) if t == want)
}

#[test]
fn u6_aggregate_add_decimal_tenths() {
    assert_eq!(add_decimal("0.1", "0.2").unwrap(), "0.3");
}

#[test]
fn u6_aggregate_add_decimal_past_u64() {
    assert_eq!(
        add_decimal("999999999999999999999999999999", "1").unwrap(),
        "1000000000000000000000000000000"
    );
}

#[test]
fn u6_aggregate_add_decimal_tiny_scale() {
    assert_eq!(
        add_decimal("0.0000000001", "0.0000000001").unwrap(),
        "0.0000000002"
    );
}

#[test]
fn u6_aggregate_add_decimal_drops_zero_tail() {
    assert_eq!(add_decimal("0.5", "0.5").unwrap(), "1");
}

#[test]
fn u6_aggregate_add_decimal_refuses_letters() {
    assert_eq!(code(add_decimal("abc", "1")), Some(ErrorCode::InvalidInput));
}

#[test]
fn u6_aggregate_add_decimal_refuses_exponent() {
    assert_eq!(code(add_decimal("1e3", "1")), Some(ErrorCode::InvalidInput));
}

#[test]
fn u6_aggregate_sum_rows_adds_totals() {
    let rows = [
        row(Some("10"), Some("2"), Some("12")),
        row(Some("10"), Some("2"), Some("12")),
    ];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.counts.input, s("20"));
    assert_eq!(sums.counts.output, s("4"));
    assert_eq!(sums.counts.total, s("24"));
}

#[test]
fn u6_aggregate_sum_rows_none_not_zero() {
    let rows = [row(Some("1"), None, None), row(Some("1"), None, None)];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.counts.cache_read, None);
    assert_eq!(sums.missing_measurements.cache_read, 2);
}

#[test]
fn u6_aggregate_sum_rows_missing_beside_known() {
    let rows = [row(None, None, Some("12")), row(None, None, None)];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.counts.total, s("12"));
    assert_eq!(sums.missing_measurements.total, 1);
}

#[test]
fn u6_aggregate_sum_rows_empty() {
    let sums = sum_rows(&[]).unwrap();
    let c = &sums.counts;
    assert!(c.input.is_none() && c.output.is_none() && c.cache_read.is_none());
    assert!(c.cache_write.is_none() && c.total.is_none());
    let m = &sums.missing_measurements;
    assert_eq!(
        [m.input, m.output, m.cache_read, m.cache_write, m.total],
        [0; 5]
    );
    assert_eq!(sums.money.len(), 0);
}

#[test]
fn u6_aggregate_money_basis_stays_apart() {
    let rows = [
        money_row(vec![money("USD", "currency", ESTIMATE, "0.0000000001")]),
        money_row(vec![money(
            "USD",
            "currency",
            UNKNOWN_BASIS,
            "0.0000000001",
        )]),
    ];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.money.len(), 2);
    assert_eq!(sums.money[0].amount, "0.0000000001");
    assert!(sums.money[0].estimated);
    assert_eq!(sums.money[1].amount, "0.0000000001");
    assert!(!sums.money[1].estimated);
}

#[test]
fn u6_aggregate_money_same_key_adds() {
    let item = || money("USD", "currency", ESTIMATE, "0.0000000001");
    let rows = [money_row(vec![item()]), money_row(vec![item()])];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.money.len(), 1);
    assert_eq!(sums.money[0].amount, "0.0000000002");
}

#[test]
fn u6_aggregate_money_currency_apart() {
    let rows = [
        money_row(vec![money("USD", "currency", ESTIMATE, "3.5")]),
        money_row(vec![money("EUR", "currency", ESTIMATE, "3.5")]),
    ];
    let sums = sum_rows(&rows).unwrap();
    assert_eq!(sums.money.len(), 2);
    assert!(sums.money.iter().all(|m| m.amount == "3.5"));
    assert!(!sums.money.iter().any(|m| m.amount == "7"));
}

#[test]
fn u6_aggregate_money_unit_apart() {
    let rows = [
        money_row(vec![money("USD", "currency", ESTIMATE, "1")]),
        money_row(vec![money("USD", "credits", ESTIMATE, "1")]),
    ];
    assert_eq!(sum_rows(&rows).unwrap().money.len(), 2);
}

#[test]
fn u6_aggregate_sum_rows_bad_decimal() {
    let rows = [row(Some("10"), None, None), row(Some("abc"), None, None)];
    assert_eq!(code(sum_rows(&rows)), Some(ErrorCode::InvalidInput));
}

#[test]
fn d1_aggregate_group_sums_key_order() {
    let rows = [
        keyed("model-two", "a1", row(None, None, None)),
        keyed("model-one", "a2", row(None, None, None)),
        keyed("model-three", "a3", row(None, None, None)),
    ];
    let keys: Vec<String> = group_sums(&rows)
        .unwrap()
        .into_iter()
        .map(|g| g.key)
        .collect();
    assert_eq!(keys, ["model-one", "model-three", "model-two"]);
}

#[test]
fn d1_aggregate_group_sums_attempts_distinct() {
    let rows = [
        keyed("k", "a1", row(None, None, None)),
        keyed("k", "a1", row(None, None, None)),
        keyed("k", "a2", row(None, None, None)),
    ];
    let groups = group_sums(&rows).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].key, "k");
    assert_eq!(groups[0].attempts, 2);
}

#[test]
fn d1_aggregate_group_sums_per_key() {
    let rows = [
        keyed("k1", "a1", row(None, None, Some("12"))),
        keyed("k1", "a2", row(None, None, Some("12"))),
        keyed("k2", "a3", row(None, None, Some("12"))),
    ];
    let groups = group_sums(&rows).unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].sums.counts.total, s("24"));
    assert_eq!(groups[1].sums.counts.total, s("12"));
}

#[test]
fn d1_aggregate_group_sums_empty() {
    assert_eq!(group_sums(&[]).unwrap().len(), 0);
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|x| x.to_string()).collect()
}

#[test]
fn u6_aggregate_task_allocation_single() {
    assert!(is_task(&task_allocation(Some("t"), &[]), "t"));
}

#[test]
fn u6_aggregate_task_allocation_shared() {
    let result = task_allocation(Some("t"), &ids(&["other"]));
    assert!(matches!(result, TaskAllocation::SharedTasks));
}

#[test]
fn u6_aggregate_task_allocation_same_contrib() {
    assert!(is_task(&task_allocation(Some("t"), &ids(&["t"])), "t"));
}

#[test]
fn u6_aggregate_task_allocation_unassigned() {
    assert!(matches!(
        task_allocation(None, &[]),
        TaskAllocation::Unassigned
    ));
}

#[test]
fn u6_aggregate_task_allocation_contrib_only() {
    assert!(is_task(&task_allocation(None, &ids(&["x"])), "x"));
}

#[test]
fn u6_aggregate_task_allocation_two_contribs() {
    let result = task_allocation(None, &ids(&["x", "y"]));
    assert!(matches!(result, TaskAllocation::SharedTasks));
}

#[test]
fn u5_aggregate_token_totals_oracle() {
    let counters = [
        Some(tc(Some(10), Some(2), Some(3), Some(1))),
        Some(tc(Some(4), Some(1), Some(0), Some(0))),
        Some(tc(Some(99), Some(99), Some(0), Some(0))),
    ];
    let totals = token_totals(&counters);
    assert_eq!((totals.turns, totals.unknown_turns), (3, 0));
    assert_eq!(totals.input_tokens, Some(113));
    assert_eq!(totals.output_tokens, Some(102));
    assert_eq!(totals.cached_input_tokens, Some(3));
    assert_eq!(totals.cached_output_tokens, Some(1));
    assert_eq!(totals.total_tokens, Some(215));
}

#[test]
fn u5_aggregate_token_totals_unknown_turn() {
    let totals = token_totals(&[None]);
    assert_eq!((totals.turns, totals.unknown_turns), (1, 1));
    assert_eq!(totals.input_tokens, None);
    assert_eq!(totals.output_tokens, None);
    assert_eq!(totals.cached_input_tokens, None);
    assert_eq!(totals.cached_output_tokens, None);
    assert_eq!(totals.total_tokens, None);
}

#[test]
fn u5_aggregate_token_totals_mixed_unknown() {
    let totals = token_totals(&[Some(tc(Some(10), Some(2), None, None)), None]);
    assert_eq!((totals.turns, totals.unknown_turns), (2, 1));
    assert_eq!(totals.input_tokens, None);
    assert_eq!(totals.output_tokens, None);
}

#[test]
fn u5_aggregate_token_totals_one_field_none() {
    let totals = token_totals(&[Some(tc(Some(10), Some(2), Some(3), None))]);
    assert_eq!(totals.input_tokens, Some(10));
    assert_eq!(totals.output_tokens, Some(2));
    assert_eq!(totals.cached_input_tokens, Some(3));
    assert_eq!(totals.cached_output_tokens, None);
    assert_eq!(totals.unknown_turns, 0);
}

fn input_sum(first: u64, second: u64) -> Option<u64> {
    let counters = [
        Some(tc(Some(first), Some(0), None, None)),
        Some(tc(Some(second), Some(0), None, None)),
    ];
    token_totals(&counters).input_tokens
}

#[test]
fn edge_token_totals_empty_slice() {
    let totals = token_totals(&[]);
    assert_eq!((totals.turns, totals.unknown_turns), (0, 0));
    assert_eq!(totals.input_tokens, Some(0));
    assert_eq!(totals.output_tokens, Some(0));
    assert_eq!(totals.cached_input_tokens, Some(0));
    assert_eq!(totals.cached_output_tokens, Some(0));
    assert_eq!(totals.total_tokens, Some(0));
}

#[test]
fn edge_token_totals_zero_counts() {
    let totals = token_totals(&[Some(tc(Some(0), Some(0), Some(0), Some(0)))]);
    assert_eq!((totals.turns, totals.unknown_turns), (1, 0));
    assert_eq!(totals.input_tokens, Some(0));
    assert_eq!(totals.total_tokens, Some(0));
}

#[test]
fn edge_token_totals_duplicate_turns_both_counted() {
    let same = || Some(tc(Some(5), Some(1), None, None));
    let totals = token_totals(&[same(), same()]);
    assert_eq!(totals.input_tokens, Some(10));
    assert_eq!(totals.total_tokens, Some(12));
}

#[test]
fn edge_token_totals_sum_bounds() {
    assert_eq!(input_sum(u64::MAX - 2, 1), Some(u64::MAX - 1));
    assert_eq!(input_sum(u64::MAX - 1, 1), Some(u64::MAX));
    assert_eq!(input_sum(u64::MAX, 1), None);
}

#[test]
fn u4_aggregate_attribution_by_tokens() {
    let turns = [
        turn(Some("worker"), Some("task_a"), 1500, Some(90), Some(10)),
        turn(Some("reviewer"), Some("task_b"), 1600, Some(10), Some(0)),
    ];
    let w = attr(&turns).unwrap();
    assert_eq!(w.increase_percent, 20.0);
    assert!(w.outside_wefton.is_none());
    assert_eq!(
        share_of(&w.agents, "worker").unwrap().approx_percent,
        18.1818
    );
    assert_eq!(
        share_of(&w.agents, "reviewer").unwrap().approx_percent,
        1.8182
    );
    assert_eq!(
        share_of(&w.tasks, "task_a").unwrap().approx_percent,
        18.1818
    );
    assert_eq!(share_of(&w.tasks, "task_b").unwrap().approx_percent, 1.8182);
    assert!(
        w.agents
            .iter()
            .chain(&w.tasks)
            .all(|x| x.estimated_by.is_none())
    );
    assert!(w.interval.from == t(1000) && w.interval.to == t(2000));
}

#[test]
fn u4_aggregate_attribution_turn_count_fallback() {
    let turns = [
        turn(Some("worker"), Some("task_a"), 1500, Some(100), Some(0)),
        turn(Some("reviewer"), Some("task_b"), 1600, None, None),
    ];
    let w = attr(&turns).unwrap();
    for (shares, a, b) in [
        (&w.agents, "worker", "reviewer"),
        (&w.tasks, "task_a", "task_b"),
    ] {
        for key in [a, b] {
            let x = share_of(shares, key).unwrap();
            assert_eq!(x.approx_percent, 10.0);
            assert_eq!(x.estimated_by, s("turns"));
        }
    }
}

#[test]
fn u4_aggregate_attribution_outside_wefton() {
    let w = attr(&[]).unwrap();
    assert_eq!(w.outside_wefton, Some(20.0));
    assert_eq!(w.agents.len(), 0);
    assert_eq!(w.tasks.len(), 0);
}

#[test]
fn u4_aggregate_attribution_zero_weight() {
    let turns = [
        turn(Some("worker"), Some("task_a"), 1500, Some(0), Some(0)),
        turn(Some("reviewer"), Some("task_b"), 1600, Some(0), Some(0)),
    ];
    let w = attr(&turns).unwrap();
    let worker = share_of(&w.agents, "worker").unwrap();
    assert_eq!(worker.approx_percent, 10.0);
    assert_eq!(worker.estimated_by, s("turns"));
    assert_eq!(
        share_of(&w.agents, "reviewer").unwrap().estimated_by,
        s("turns")
    );
    assert_eq!(
        share_of(&w.tasks, "task_a").unwrap().estimated_by,
        s("turns")
    );
}

#[test]
fn u4_aggregate_attribution_reset_changed() {
    let (p, c) = (
        reading(Some(10.0), Some(t(9000))),
        reading(Some(30.0), Some(t(9500))),
    );
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn u4_aggregate_attribution_no_increase() {
    let (p, c) = pair(Some(30.0), Some(30.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn u4_aggregate_attribution_decrease() {
    let (p, c) = pair(Some(30.0), Some(10.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn u4_aggregate_attribution_unknown_percent() {
    let (p, c) = pair(None, Some(30.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn u4_aggregate_attribution_start_excluded() {
    let w = attr(&[turn(Some("worker"), Some("task_a"), 1000, Some(1), Some(1))]).unwrap();
    assert_eq!(w.outside_wefton, Some(20.0));
    assert_eq!(w.agents.len(), 0);
}

#[test]
fn u4_aggregate_attribution_end_included() {
    let w = attr(&[turn(Some("worker"), Some("task_a"), 2000, Some(1), Some(1))]).unwrap();
    assert!(w.outside_wefton.is_none());
    assert_eq!(w.agents.len(), 1);
    assert_eq!(w.agents[0].approx_percent, 20.0);
}

#[test]
fn edge_attribute_previous_zero_percent() {
    let (p, c) = pair(Some(0.0), Some(10.0));
    let w = attribute_increase(&p, &c, &iv(1000, 2000), &[]).unwrap();
    assert_eq!(w.increase_percent, 10.0);
}

#[test]
fn edge_attribute_previous_negative_percent() {
    let (p, c) = pair(Some(-5.0), Some(10.0));
    let w = attribute_increase(&p, &c, &iv(1000, 2000), &[]).unwrap();
    assert_eq!(w.increase_percent, 15.0);
}

#[test]
fn edge_attribute_previous_nan_percent() {
    let (p, c) = pair(Some(f64::NAN), Some(30.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn edge_attribute_current_zero_percent() {
    let (p, c) = pair(Some(0.0), Some(0.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn edge_attribute_current_percent_unknown() {
    let (p, c) = pair(Some(10.0), None);
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn edge_attribute_current_negative_percent() {
    let (p, c) = pair(Some(10.0), Some(-5.0));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn edge_attribute_current_nan_percent() {
    let (p, c) = pair(Some(10.0), Some(f64::NAN));
    assert!(attribute_increase(&p, &c, &iv(1000, 2000), &[]).is_none());
}

#[test]
fn edge_attribute_same_reading_twice() {
    let r = reading(Some(30.0), Some(t(9000)));
    assert!(attribute_increase(&r, &r, &iv(1000, 2000), &[]).is_none());
}

fn outside_for(at: u64) -> bool {
    let turns = [turn(Some("worker"), Some("task_a"), at, Some(1), Some(1))];
    attr(&turns).unwrap().outside_wefton == Some(20.0)
}

#[test]
fn edge_attribute_interval_zero_length() {
    let (p, c) = pair(Some(10.0), Some(30.0));
    let turns = [turn(Some("worker"), None, 1500, Some(1), Some(1))];
    let w = attribute_increase(&p, &c, &iv(1500, 1500), &turns).unwrap();
    assert_eq!(w.outside_wefton, Some(20.0));
    assert_eq!(w.agents.len(), 0);
}

#[test]
fn edge_attribute_interval_bounds() {
    assert!(outside_for(999), "one second before from is outside");
    assert!(!outside_for(1001), "one second after from is inside");
    assert!(!outside_for(1999), "one second before to is inside");
    assert!(outside_for(2001), "one second after to is outside");
}

#[test]
fn edge_attribute_interval_inverted_is_none() {
    let (p, c) = pair(Some(10.0), Some(30.0));
    assert!(attribute_increase(&p, &c, &iv(2000, 1000), &[]).is_none());
}

#[test]
fn edge_attribute_blank_agent_ids_keep_keys() {
    let turns = [
        turn(Some(""), Some("t"), 1500, Some(5), Some(5)),
        turn(Some(" "), Some("t"), 1600, Some(5), Some(5)),
    ];
    let w = attr(&turns).unwrap();
    assert_eq!(share_of(&w.agents, "").unwrap().approx_percent, 10.0);
    assert_eq!(share_of(&w.agents, " ").unwrap().approx_percent, 10.0);
}

#[test]
fn edge_attribute_turn_without_task_left_out_of_tasks() {
    let turns = [
        turn(Some("worker"), None, 1500, Some(5), Some(5)),
        turn(Some("reviewer"), Some("task_b"), 1600, Some(5), Some(5)),
    ];
    let w = attr(&turns).unwrap();
    assert_eq!(w.agents.len(), 2);
    assert_eq!(w.tasks.len(), 1);
    assert_eq!(share_of(&w.tasks, "task_b").unwrap().approx_percent, 10.0);
}

#[test]
fn edge_attribute_one_count_missing_falls_back_to_turns() {
    let turns = [
        turn(Some("worker"), Some("a"), 1500, Some(100), None),
        turn(Some("reviewer"), Some("b"), 1600, Some(1), Some(1)),
    ];
    let w = attr(&turns).unwrap();
    let worker = share_of(&w.agents, "worker").unwrap();
    assert_eq!(worker.approx_percent, 10.0);
    assert_eq!(worker.estimated_by, s("turns"));
}

#[test]
fn edge_attribute_nonascii_agent_id() {
    let w = attr(&[turn(Some("\u{5de5}\u{4eba}"), None, 1500, Some(1), Some(1))]).unwrap();
    assert_eq!(
        share_of(&w.agents, "\u{5de5}\u{4eba}")
            .unwrap()
            .approx_percent,
        20.0
    );
}

#[test]
fn edge_attribute_same_agent_turns_merge() {
    let turns = [
        turn(Some("worker"), Some("a"), 1500, Some(30), Some(0)),
        turn(Some("worker"), Some("b"), 1600, Some(10), Some(0)),
    ];
    let w = attr(&turns).unwrap();
    assert_eq!(w.agents.len(), 1);
    assert_eq!(w.agents[0].approx_percent, 20.0);
    assert_eq!(share_of(&w.tasks, "a").unwrap().approx_percent, 15.0);
}

#[test]
fn edge_attribute_task_shared_by_two_agents() {
    let turns = [
        turn(Some("worker"), Some("t"), 1500, Some(10), Some(0)),
        turn(Some("reviewer"), Some("t"), 1600, Some(10), Some(0)),
    ];
    let w = attr(&turns).unwrap();
    assert_eq!(share_of(&w.agents, "worker").unwrap().approx_percent, 10.0);
    assert_eq!(w.tasks.len(), 1);
    assert_eq!(w.tasks[0].approx_percent, 20.0);
}

#[test]
fn u5_aggregate_approx_total_single() {
    assert_eq!(approx_percent_total(&[share("worker", 2.5)]), Some(2.5));
}

#[test]
fn u5_aggregate_approx_total_sums() {
    let shares = [share("worker", 2.5), share("worker", 1.5)];
    assert_eq!(approx_percent_total(&shares), Some(4.0));
}

#[test]
fn u5_aggregate_approx_total_none() {
    assert_eq!(approx_percent_total(&[]), None);
}

#[test]
fn quota_hold_text_retains_fixed_operator_bytes() {
    use wefton_contracts::usage_check_records::Language;
    use wefton_usage_rules::present::quota_hold_text;
    let reset = Some(UNIX_EPOCH + Duration::from_secs(1_794_618_000));
    assert_eq!(
        quota_hold_text("runtime.r", "subscription", reset, "a1", Language::En),
        "runtime.r has used up its subscription quota (resets at 2026-11-14T01:00:00.000Z); Wefton holds it until then; to retry now: wefton agent resume a1 --actor agent:<leader>|human:<name>"
    );
    assert_eq!(
        quota_hold_text("runtime.r", "trial-free", None, "a1", Language::En),
        "runtime.r has used up its free quota (reset time unknown); Wefton holds it until then; to retry now: wefton agent resume a1 --actor agent:<leader>|human:<name>"
    );
    assert_eq!(
        quota_hold_text(
            "runtime.r",
            "subscription",
            reset,
            "worker-one",
            Language::En
        ),
        "runtime.r has used up its subscription quota (resets at 2026-11-14T01:00:00.000Z); Wefton holds it until then; to retry now: wefton agent resume worker-one --actor agent:<leader>|human:<name>"
    );
    assert_eq!(
        quota_hold_text(
            "r",
            "FREE",
            Some(UNIX_EPOCH - Duration::from_millis(1)),
            "a",
            Language::ZhTw
        ),
        "r has used up its free quota (resets at 1969-12-31T23:59:59.999Z); Wefton holds it until then; to retry now: wefton agent resume a --actor agent:<leader>|human:<name>"
    );
}
