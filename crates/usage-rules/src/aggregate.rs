use std::collections::{BTreeMap, BTreeSet};
use wefton_contracts::usage_records::TokenCounters;
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

pub fn add_decimal(a: &str, b: &str) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let (x, x_scale) = decimal_parts(a)?;
    let (y, y_scale) = decimal_parts(b)?;
    let scale = x_scale.max(y_scale);
    let x = format!("{x}{}", "0".repeat(scale - x_scale));
    let y = format!("{y}{}", "0".repeat(scale - y_scale));
    let sum = add_digits(&x, &y);
    if scale == 0 {
        return Ok(sum);
    }
    let padded = format!("{sum:0>width$}", width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    let fraction = fraction.trim_end_matches('0');
    Ok(if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    })
}

fn invalid(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn decimal_parts(text: &str) -> Result<(String, usize), WeftonError> {
    let mut pieces = text.split('.');
    let whole = pieces.next().unwrap_or("");
    let fraction = pieces.next().unwrap_or("");
    let digits = format!("{whole}{fraction}");
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("value is not a decimal string"));
    }
    Ok((digits, fraction.len()))
}

fn add_digits(a: &str, b: &str) -> String {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let digit_at = |text: &[u8], i: usize| {
        text.len()
            .checked_sub(i + 1)
            .and_then(|k| text.get(k))
            .map_or(0, |d| d - b'0')
    };
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut carry = 0;
    let mut i = 0;
    while i < a.len() || i < b.len() || carry > 0 {
        let total = digit_at(a, i) + digit_at(b, i) + carry;
        out.push(b'0' + total % 10);
        carry = total / 10;
        i += 1;
    }
    out.reverse();
    let text = String::from_utf8_lossy(&out);
    match text.trim_start_matches('0') {
        "" => "0".to_string(),
        trimmed => trimmed.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounterField {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    Total,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldCounts {
    pub input: Option<String>,
    pub output: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
    pub total: Option<String>,
    /// Requests the provider served: how many went to each entry.
    pub requests: Option<String>,
    pub reasoning: Option<String>,
    /// Whether the matching count is our own estimate: a reservation
    /// kept as spent without a provider report. An estimate is shown
    /// as estimated, never silently as reported.
    pub estimated_input: bool,
    pub estimated_output: bool,
    pub estimated_cache_read: bool,
    pub estimated_cache_write: bool,
    pub estimated_total: bool,
    pub estimated_requests: bool,
    pub estimated_reasoning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingCounts {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
    pub requests: u64,
    pub reasoning: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyAmount {
    pub currency: String,
    pub unit: String,
    pub basis: String,
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneySum {
    pub currency: String,
    pub unit: String,
    pub basis: String,
    pub amount: String,
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredRow {
    pub counts: crate::aggregate::FieldCounts,
    pub money: Vec<crate::aggregate::MoneyAmount>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggregateSums {
    pub counts: crate::aggregate::FieldCounts,
    pub missing_measurements: crate::aggregate::MissingCounts,
    pub money: Vec<crate::aggregate::MoneySum>,
}

/// Weighted token cost, in hundredths of an input token. A missing or
/// estimated component makes the measured score unknown.
pub fn result_cost(counts: &FieldCounts) -> Option<u128> {
    let measured = |value: &Option<String>, estimated: bool| {
        if estimated {
            None
        } else {
            value.as_deref()?.parse::<u128>().ok()
        }
    };
    [
        (100, measured(&counts.input, counts.estimated_input)),
        (
            125,
            measured(&counts.cache_write, counts.estimated_cache_write),
        ),
        (
            10,
            measured(&counts.cache_read, counts.estimated_cache_read),
        ),
        (500, measured(&counts.output, counts.estimated_output)),
    ]
    .into_iter()
    .try_fold(0u128, |sum, (weight, count)| {
        sum.checked_add(count?.checked_mul(weight)?)
    })
}

/// Direct Codex input includes cached reads. A missing cache-write
/// counter is already covered by the input side, not a separate charge.
pub fn codex_result_cost(counts: &FieldCounts) -> Option<u128> {
    if counts.estimated_input || counts.estimated_cache_read || counts.estimated_cache_write {
        return None;
    }
    let input = counts.input.as_deref()?.parse::<u64>().ok()?;
    let cached = counts.cache_read.as_deref()?.parse::<u64>().ok()?;
    let mut disjoint = counts.clone();
    disjoint.input = Some(input.checked_sub(cached)?.to_string());
    if disjoint.cache_write.is_none() {
        disjoint.cache_write = Some("0".into());
    }
    result_cost(&disjoint)
}

pub fn sum_rows(
    rows: &[crate::aggregate::MeasuredRow],
) -> Result<crate::aggregate::AggregateSums, wefton_foundation::core_error::WeftonError> {
    sum_refs(rows.iter())
}

fn add_field(
    sum: &mut Option<String>,
    missing: &mut u64,
    value: Option<&str>,
) -> Result<(), WeftonError> {
    match value {
        None => *missing += 1,
        Some(v) => *sum = Some(add_decimal(sum.as_deref().unwrap_or("0"), v)?),
    }
    Ok(())
}

fn sum_refs<'a>(rows: impl Iterator<Item = &'a MeasuredRow>) -> Result<AggregateSums, WeftonError> {
    let mut counts = FieldCounts {
        input: None,
        output: None,
        cache_read: None,
        cache_write: None,
        total: None,
        requests: None,
        reasoning: None,
        estimated_input: false,
        estimated_output: false,
        estimated_cache_read: false,
        estimated_cache_write: false,
        estimated_total: false,
        estimated_requests: false,
        estimated_reasoning: false,
    };
    let mut miss = MissingCounts {
        input: 0,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        total: 0,
        requests: 0,
        reasoning: 0,
    };
    let mut money: Vec<MoneySum> = Vec::new();
    for row in rows {
        let c = &row.counts;
        add_field(&mut counts.input, &mut miss.input, c.input.as_deref())?;
        add_field(&mut counts.output, &mut miss.output, c.output.as_deref())?;
        add_field(
            &mut counts.cache_read,
            &mut miss.cache_read,
            c.cache_read.as_deref(),
        )?;
        add_field(
            &mut counts.cache_write,
            &mut miss.cache_write,
            c.cache_write.as_deref(),
        )?;
        add_field(&mut counts.total, &mut miss.total, c.total.as_deref())?;
        add_field(
            &mut counts.requests,
            &mut miss.requests,
            c.requests.as_deref(),
        )?;
        add_field(
            &mut counts.reasoning,
            &mut miss.reasoning,
            c.reasoning.as_deref(),
        )?;
        // A sum containing any estimate is itself an estimate: the flag
        // only ever flows from a measured value, never from a gap.
        counts.estimated_input |= c.input.is_some() && c.estimated_input;
        counts.estimated_output |= c.output.is_some() && c.estimated_output;
        counts.estimated_cache_read |= c.cache_read.is_some() && c.estimated_cache_read;
        counts.estimated_cache_write |= c.cache_write.is_some() && c.estimated_cache_write;
        counts.estimated_total |= c.total.is_some() && c.estimated_total;
        counts.estimated_requests |= c.requests.is_some() && c.estimated_requests;
        counts.estimated_reasoning |= c.reasoning.is_some() && c.estimated_reasoning;
        for item in &row.money {
            let same = |m: &&mut MoneySum| {
                m.currency == item.currency && m.unit == item.unit && m.basis == item.basis
            };
            if let Some(m) = money.iter_mut().find(same) {
                m.amount = add_decimal(&m.amount, &item.amount)?;
            } else {
                money.push(MoneySum {
                    currency: item.currency.clone(),
                    unit: item.unit.clone(),
                    basis: item.basis.clone(),
                    amount: add_decimal("0", &item.amount)?,
                    estimated: item.basis == "cli_calculated_estimate",
                });
            }
        }
    }
    Ok(AggregateSums {
        counts,
        missing_measurements: miss,
        money,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedRow {
    pub key: String,
    pub attempt_id: String,
    pub row: crate::aggregate::MeasuredRow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggregateGroup {
    pub key: String,
    pub attempts: u64,
    pub sums: crate::aggregate::AggregateSums,
    /// Input including cached tokens, when the accounting convention is known.
    pub cache_input_total: Option<u64>,
    /// Sorted unique runtime ids behind this group, so missing counters can
    /// name who did not report them. Empty when the builder has no runtime
    /// evidence (for example the keyed-rows helper below).
    pub runtimes: Vec<String>,
}

pub fn group_sums(
    rows: &[crate::aggregate::KeyedRow],
) -> Result<Vec<crate::aggregate::AggregateGroup>, wefton_foundation::core_error::WeftonError> {
    let mut groups: BTreeMap<&str, Vec<&KeyedRow>> = BTreeMap::new();
    for row in rows {
        groups.entry(row.key.as_str()).or_default().push(row);
    }
    let mut out = Vec::with_capacity(groups.len());
    for (key, members) in groups {
        let attempts: BTreeSet<&str> = members.iter().map(|m| m.attempt_id.as_str()).collect();
        out.push(AggregateGroup {
            key: key.to_string(),
            attempts: attempts.len() as u64,
            sums: sum_refs(members.iter().map(|m| &m.row))?,
            cache_input_total: None,
            runtimes: Vec::new(),
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskAllocation {
    Task(String),
    SharedTasks,
    Unassigned,
}

pub fn task_allocation(
    task_id: Option<&str>,
    contributor_task_ids: &[String],
) -> crate::aggregate::TaskAllocation {
    let tasks: BTreeSet<&str> = task_id
        .into_iter()
        .chain(contributor_task_ids.iter().map(String::as_str))
        .filter(|t| !t.is_empty())
        .collect();
    let mut distinct = tasks.into_iter();
    match (distinct.next(), distinct.next()) {
        (None, _) => TaskAllocation::Unassigned,
        (Some(only), None) => TaskAllocation::Task(only.to_string()),
        (Some(_), Some(_)) => TaskAllocation::SharedTasks,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenTotals {
    pub turns: u64,
    pub unknown_turns: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cached_output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

pub fn token_totals(
    counters: &[Option<wefton_contracts::usage_records::TokenCounters>],
) -> crate::aggregate::TokenTotals {
    type Pick = fn(&TokenCounters) -> Option<u64>;
    let field = |pick: Pick| {
        counters.iter().try_fold(0u64, |acc, c| {
            c.as_ref().and_then(pick).and_then(|v| acc.checked_add(v))
        })
    };
    let input_tokens = field(|c| c.input_count);
    let output_tokens = field(|c| c.output_count);
    let unknown_turns = counters
        .iter()
        .filter(|c| {
            c.as_ref()
                .is_none_or(|c| c.input_count.is_none() || c.output_count.is_none())
        })
        .count();
    TokenTotals {
        turns: counters.len() as u64,
        unknown_turns: unknown_turns as u64,
        input_tokens,
        output_tokens,
        cached_input_tokens: field(|c| c.cache_read_count),
        cached_output_tokens: field(|c| c.cache_write_count),
        total_tokens: input_tokens
            .zip(output_tokens)
            .and_then(|(i, o)| i.checked_add(o)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributionInterval {
    pub from: std::time::SystemTime,
    pub to: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributedTurn {
    pub agent_id: Option<String>,
    pub task_id: Option<String>,
    pub ended_at: std::time::SystemTime,
    pub input_count: Option<u64>,
    pub output_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttributionShare {
    pub key: Option<String>,
    pub approx_percent: f64,
    pub estimated_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowAttribution {
    pub runtime: String,
    pub pool: String,
    pub window: String,
    pub interval: crate::aggregate::AttributionInterval,
    pub increase_percent: f64,
    pub outside_wefton: Option<f64>,
    pub agents: Vec<crate::aggregate::AttributionShare>,
    pub tasks: Vec<crate::aggregate::AttributionShare>,
}

pub fn attribute_increase(
    previous: &wefton_contracts::usage_records::QuotaReading,
    current: &wefton_contracts::usage_records::QuotaReading,
    interval: &crate::aggregate::AttributionInterval,
    turns: &[crate::aggregate::AttributedTurn],
) -> Option<crate::aggregate::WindowAttribution> {
    let (before, after) = (previous.used_percent?, current.used_percent?);
    if previous.reset_at_utc != current.reset_at_utc
        || !before.is_finite()
        || !after.is_finite()
        || after <= before
        || interval.to < interval.from
    {
        return None;
    }
    let increase = after - before;
    let inside: Vec<&AttributedTurn> = turns
        .iter()
        .filter(|t| t.ended_at > interval.from && t.ended_at <= interval.to)
        .collect();
    let mut attribution = WindowAttribution {
        runtime: current.quota.runtime_or_route_id.clone(),
        pool: current.quota.pool.clone(),
        window: current.quota.window.clone(),
        interval: AttributionInterval {
            from: interval.from,
            to: interval.to,
        },
        increase_percent: increase,
        outside_wefton: None,
        agents: Vec::new(),
        tasks: Vec::new(),
    };
    if inside.is_empty() {
        attribution.outside_wefton = Some(increase);
        return Some(attribution);
    }
    let known = |t: &AttributedTurn| Some(u128::from(t.input_count?) + u128::from(t.output_count?));
    let token_total = inside
        .iter()
        .try_fold(0u128, |sum, t| known(t).map(|w| sum + w));
    let by_tokens = token_total.is_some_and(|total| total > 0);
    let weight = |t: &AttributedTurn| match known(t) {
        Some(w) if by_tokens => w as f64,
        _ => 1.0,
    };
    let split = |key_of: fn(&AttributedTurn) -> Option<&String>, keep_unkeyed: bool| {
        let mut groups: Vec<(Option<&String>, f64)> = Vec::new();
        for t in &inside {
            let key = key_of(t);
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1 += weight(t),
                None => groups.push((key, weight(t))),
            }
        }
        let total: f64 = groups.iter().map(|g| g.1).sum();
        groups
            .into_iter()
            .filter(|g| keep_unkeyed || g.0.is_some())
            .map(|(key, w)| AttributionShare {
                key: key.cloned(),
                approx_percent: round4(increase * w / total),
                estimated_by: (!by_tokens).then(|| "turns".to_string()),
            })
            .collect::<Vec<_>>()
    };
    attribution.agents = split(|t| t.agent_id.as_ref(), true);
    attribution.tasks = split(|t| t.task_id.as_ref(), false);
    Some(attribution)
}

fn round4(value: f64) -> f64 {
    let scaled = value * 10000.0;
    let floor = scaled.floor();
    (if scaled - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }) / 10000.0
}

pub fn approx_percent_total(shares: &[crate::aggregate::AttributionShare]) -> Option<f64> {
    (!shares.is_empty()).then(|| round4(shares.iter().map(|s| s.approx_percent).sum()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code<T>(result: Result<T, WeftonError>) -> Option<ErrorCode> {
        result.err().map(|e| e.code)
    }

    fn s(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    fn row(input: Option<&str>, output: Option<&str>, total: Option<&str>) -> MeasuredRow {
        let text = |v: Option<&str>| v.map(String::from);
        MeasuredRow {
            counts: FieldCounts {
                input: text(input),
                output: text(output),
                cache_read: None,
                cache_write: None,
                total: text(total),
                requests: None,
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
        }
    }

    fn keyed(key: &str, attempt: &str, row: MeasuredRow) -> KeyedRow {
        KeyedRow {
            key: key.into(),
            attempt_id: attempt.into(),
            row,
        }
    }

    fn share(key: &str, pct: f64) -> AttributionShare {
        AttributionShare {
            key: s(key),
            approx_percent: pct,
            estimated_by: None,
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }

    fn is_task(result: &TaskAllocation, want: &str) -> bool {
        matches!(result, TaskAllocation::Task(t) if t == want)
    }

    fn bad_group(text: &str) -> Option<ErrorCode> {
        let rows = [
            keyed("k1", "a1", row(Some("12"), None, None)),
            keyed("k2", "a2", row(Some(text), None, None)),
        ];
        code(group_sums(&rows))
    }

    #[test]
    fn edge_add_decimal_a_whitespace_refused() {
        assert_eq!(code(add_decimal(" ", "1")), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_add_decimal_a_negative_refused() {
        assert_eq!(code(add_decimal("-1", "1")), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_add_decimal_a_nonascii_refused() {
        assert_eq!(
            code(add_decimal("\u{ff11}", "1")),
            Some(ErrorCode::InvalidInput)
        );
    }

    #[test]
    fn edge_add_decimal_b_whitespace_refused() {
        assert_eq!(code(add_decimal("1", " ")), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_add_decimal_b_negative_refused() {
        assert_eq!(code(add_decimal("1", "-1")), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_add_decimal_b_letters_refused() {
        assert_eq!(code(add_decimal("1", "abc")), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_add_decimal_b_nonascii_refused() {
        assert_eq!(
            code(add_decimal("1", "\u{ff11}")),
            Some(ErrorCode::InvalidInput)
        );
    }

    #[test]
    fn edge_add_decimal_b_equal_operands() {
        assert_eq!(add_decimal("1.5", "1.5").unwrap(), "3");
    }

    #[test]
    fn edge_add_decimal_b_valid() {
        assert_eq!(add_decimal("1", "2").unwrap(), "3");
    }

    #[test]
    fn edge_sum_rows_empty_and_zero_counts_are_known() {
        for text in ["", "0"] {
            let sums = sum_rows(&[row(Some(text), None, None)]).unwrap();
            assert_eq!(sums.counts.input, s("0"));
            assert_eq!(sums.missing_measurements.input, 0);
        }
    }

    #[test]
    fn edge_sum_rows_whitespace_count_refused() {
        let rows = [row(Some("10"), None, None), row(Some(" "), None, None)];
        assert_eq!(code(sum_rows(&rows)), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_sum_rows_negative_count_refused() {
        let rows = [row(Some("10"), None, None), row(Some("-1"), None, None)];
        assert_eq!(code(sum_rows(&rows)), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_sum_rows_nonascii_count_refused() {
        let rows = [
            row(Some("10"), None, None),
            row(Some("\u{ff11}"), None, None),
        ];
        assert_eq!(code(sum_rows(&rows)), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_group_sums_blank_keys_are_groups() {
        for key in ["", " "] {
            let groups = group_sums(&[keyed(key, "a1", row(None, None, Some("1")))]).unwrap();
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].key, key);
            assert_eq!(groups[0].sums.counts.total, s("1"));
        }
    }

    #[test]
    fn edge_group_sums_zero_count_row() {
        let groups = group_sums(&[keyed("k", "a1", row(Some("0"), None, None))]).unwrap();
        assert_eq!(groups[0].sums.counts.input, s("0"));
        assert_eq!(groups[0].sums.missing_measurements.input, 0);
    }

    #[test]
    fn edge_group_sums_missing_counter_counted() {
        let rows = [
            keyed("k", "a1", row(Some("5"), None, None)),
            keyed("k", "a2", row(None, None, None)),
        ];
        let groups = group_sums(&rows).unwrap();
        assert_eq!(groups[0].sums.counts.input, s("5"));
        assert_eq!(groups[0].sums.missing_measurements.input, 1);
    }

    #[test]
    fn edge_group_sums_negative_count_refused() {
        assert_eq!(bad_group("-1"), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_group_sums_bad_decimal_refused() {
        assert_eq!(bad_group("abc"), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_group_sums_nonascii_count_refused() {
        assert_eq!(bad_group("\u{ff11}"), Some(ErrorCode::InvalidInput));
    }

    #[test]
    fn edge_task_allocation_blank_ids() {
        let empty = task_allocation(Some(""), &[]);
        assert!(matches!(empty, TaskAllocation::Unassigned));
        assert!(is_task(&task_allocation(Some(" "), &[]), " "));
    }

    #[test]
    fn edge_task_allocation_nonascii_id() {
        assert!(is_task(
            &task_allocation(Some("\u{5de5}\u{4f5c}"), &[]),
            "\u{5de5}\u{4f5c}"
        ));
    }

    #[test]
    fn edge_task_allocation_blank_contributors() {
        let empty = task_allocation(None, &ids(&[""]));
        assert!(matches!(empty, TaskAllocation::Unassigned));
        assert!(is_task(&task_allocation(None, &ids(&[" "])), " "));
    }

    #[test]
    fn edge_task_allocation_nonascii_contributor() {
        assert!(is_task(
            &task_allocation(None, &ids(&["\u{5de5}"])),
            "\u{5de5}"
        ));
    }

    #[test]
    fn edge_approx_total_zero_share() {
        assert_eq!(approx_percent_total(&[share("worker", 0.0)]), Some(0.0));
    }

    #[test]
    fn edge_approx_total_unkeyed_share_counts() {
        let unkeyed = AttributionShare {
            key: None,
            approx_percent: 3.0,
            estimated_by: s("turns"),
        };
        assert_eq!(
            approx_percent_total(&[unkeyed, share("worker", 1.0)]),
            Some(4.0)
        );
    }

    #[test]
    fn edge_approx_total_negative_share() {
        let shares = [share("worker", -1.0), share("worker", 3.0)];
        assert_eq!(approx_percent_total(&shares), Some(2.0));
    }

    #[test]
    fn edge_approx_total_nan_share() {
        let total = approx_percent_total(&[share("worker", f64::NAN)]);
        assert!(matches!(total, Some(v) if v.is_nan()));
    }

    #[test]
    fn edge_add_decimal_empty_reads_zero() {
        assert_eq!(add_decimal("", "5").unwrap(), "5");
        assert_eq!(add_decimal("5", "").unwrap(), "5");
    }

    #[test]
    fn edge_add_decimal_zero() {
        assert_eq!(add_decimal("0", "5").unwrap(), "5");
        assert_eq!(add_decimal("5", "0").unwrap(), "5");
    }
}
