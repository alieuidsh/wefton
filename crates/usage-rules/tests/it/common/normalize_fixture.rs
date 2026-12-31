use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{
    TokenCompleteness, TokenContribution, TokenCounters, TokenCursor, TokenInterval,
    TokenIntervalCoverage, TokenSnapshot,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_usage_rules::usage_normalize::{
    ModelUsageRow, accumulate, accumulated_usage, usage_accumulator,
};

pub fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

pub fn before_epoch(seconds: u64) -> SystemTime {
    UNIX_EPOCH - Duration::from_secs(seconds)
}

pub fn cursor(sequence: u64) -> TokenCursor {
    TokenCursor {
        source_identity: "src".to_string(),
        sequence,
    }
}

pub fn cursor_in(identity: &str, sequence: u64) -> TokenCursor {
    TokenCursor {
        source_identity: identity.to_string(),
        sequence,
    }
}

pub fn counters(input: Option<u64>, output: Option<u64>, total: Option<u64>) -> TokenCounters {
    TokenCounters {
        input_count: input,
        output_count: output,
        cache_read_count: None,
        cache_write_count: None,
        total_count: total,
    }
}

pub fn contribution(
    id: &str,
    sequence: u64,
    runtime: &str,
    counters: TokenCounters,
) -> TokenContribution {
    TokenContribution {
        project_id: "proj-s16b".to_string(),
        contribution_id: id.to_string(),
        turn_id: format!("turn-{id}"),
        cursor: cursor(sequence),
        runtime_id: runtime.to_string(),
        agent_id: "a".to_string(),
        task_id: None,
        model_id: None,
        event_at: at(2_000),
        committed_at: at(2_000 + sequence),
        reported_total: counters.total_count,
        counters,
        completeness: TokenCompleteness {
            total_unknown: false,
            components_complete: true,
            coverage_reasons: Vec::new(),
            other_reasons: Vec::new(),
            cache_schema: None,
        },
    }
}

pub fn contrib_full(id: &str, sequence: u64, runtime: &str) -> TokenContribution {
    contribution(id, sequence, runtime, counters(Some(10), Some(2), Some(12)))
}

pub fn c1() -> TokenContribution {
    TokenContribution {
        model_id: Some("family/model-a".to_string()),
        ..contribution("c1", 1, "R", counters(Some(10), Some(2), Some(12)))
    }
}

pub fn c2() -> TokenContribution {
    let mut c2 = contribution("c2", 2, "S", counters(None, None, Some(9)));
    c2.event_at = at(1_000);
    c2.completeness.components_complete = false;
    c2
}

pub fn c3() -> TokenContribution {
    let mut c3 = contribution("c3", 3, "R", counters(Some(3), Some(2), None));
    c3.completeness.total_unknown = true;
    c3
}

pub fn snapshot(
    contributions: Vec<TokenContribution>,
    earliest: Option<u64>,
    current: Option<u64>,
) -> TokenSnapshot {
    TokenSnapshot {
        project_id: "proj-s16b".to_string(),
        contributions,
        earliest_retained_cursor: earliest.map(cursor),
        current_cursor: current.map(cursor),
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: at(9_000),
    }
}

pub fn snap(
    project: &str,
    contributions: Vec<TokenContribution>,
    earliest: Option<TokenCursor>,
    current: Option<TokenCursor>,
) -> TokenSnapshot {
    TokenSnapshot {
        project_id: project.to_string(),
        contributions,
        earliest_retained_cursor: earliest,
        current_cursor: current,
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: at(9_000),
    }
}

pub fn interval(previous: u64, high: u64) -> TokenInterval {
    TokenInterval {
        previous_cursor: Some(cursor(previous)),
        high_water_cursor: Some(cursor(high)),
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
    }
}

pub fn window_at(previous: Option<TokenCursor>, high: TokenCursor) -> TokenInterval {
    TokenInterval {
        previous_cursor: previous,
        high_water_cursor: Some(high),
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
    }
}

pub fn ids(contributions: &[TokenContribution]) -> Vec<&str> {
    contributions
        .iter()
        .map(|contribution| contribution.contribution_id.as_str())
        .collect()
}

pub fn sequences(interval: &TokenInterval) -> (Option<u64>, Option<u64>) {
    (
        interval
            .previous_cursor
            .as_ref()
            .map(|cursor| cursor.sequence),
        interval
            .high_water_cursor
            .as_ref()
            .map(|cursor| cursor.sequence),
    )
}

pub fn n(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub fn obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

pub fn io(input: u64, output: u64) -> JsonValue {
    obj(&[("input_tokens", n(input)), ("output_tokens", n(output))])
}

pub fn tuple(counters: &TokenCounters) -> [Option<u64>; 5] {
    [
        counters.input_count,
        counters.output_count,
        counters.cache_read_count,
        counters.cache_write_count,
        counters.total_count,
    ]
}

pub fn turn_total(nodes: &[(JsonValue, Option<&str>, Option<&str>)]) -> Option<u64> {
    let mut accumulator = usage_accumulator();
    for (node, hint, event) in nodes {
        accumulate(&mut accumulator, node, *hint, *event);
    }
    accumulated_usage(&accumulator)
        .usage
        .and_then(|usage| usage.counters.total_count)
}

pub fn total_unknown_node(models: &[(&str, u64, u64)]) -> JsonValue {
    let rows = models
        .iter()
        .map(|(model, input, output)| {
            obj(&[
                ("model", s(model)),
                ("input_tokens", n(*input)),
                ("output_tokens", n(*output)),
            ])
        })
        .collect();
    obj(&[
        ("total_unknown", JsonValue::Bool(true)),
        ("models", JsonValue::Array(rows)),
    ])
}

pub fn with_message_id(id: &str) -> JsonValue {
    obj(&[
        ("input_tokens", n(10)),
        ("output_tokens", n(2)),
        ("message", obj(&[("response_id", s(id))])),
    ])
}

pub fn with_response_id(id: &str) -> JsonValue {
    obj(&[
        ("input_tokens", n(10)),
        ("output_tokens", n(2)),
        ("response_id", s(id)),
    ])
}

pub fn model_row(model: Option<&str>) -> ModelUsageRow {
    ModelUsageRow {
        model: model.map(str::to_string),
        counters: counters(Some(1), Some(1), Some(2)),
        total_unknown: false,
    }
}
