use crate::aggregate::CounterField;
use std::collections::{BTreeMap, BTreeSet};
use wefton_contracts::usage_records::TokenCounters;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::server_depth::exceeds_json_depth;

type JsonMap = BTreeMap<String, JsonValue>;

const NOT_KNOWN: &str = "not known";
const MAX_SAFE: u64 = 9_007_199_254_740_991;
const FIELDS: [CounterField; 4] = [
    CounterField::Input,
    CounterField::Output,
    CounterField::CacheRead,
    CounterField::CacheWrite,
];
const FIELD_NAMES: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cached_input_tokens",
    "cached_output_tokens",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounterSchema {
    DisjointComponents,
}

pub fn counter_aliases(field: crate::aggregate::CounterField) -> Vec<String> {
    aliases(&field)
        .iter()
        .map(|alias| alias.to_string())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedCounters {
    pub counters: wefton_contracts::usage_records::TokenCounters,
    pub total_unknown: bool,
}

pub fn normalize_counters(
    value: &wefton_foundation::core_error::JsonValue,
    schema: Option<crate::usage_normalize::CounterSchema>,
) -> Option<crate::usage_normalize::NormalizedCounters> {
    let map = object_of(value)?;
    let disjoint = matches!(schema, Some(CounterSchema::DisjointComponents));
    let counters = counters_of(map, disjoint, marked_unknown(map));
    let total_unknown = counters.total_count.is_none();
    Some(NormalizedCounters {
        counters,
        total_unknown,
    })
}

pub fn known_model_name(value: &str) -> Option<String> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte);
    ((1..=128).contains(&value.len()) && value.bytes().all(allowed)).then(|| value.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownField {
    pub field: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelUsageRow {
    pub model: Option<String>,
    pub counters: wefton_contracts::usage_records::TokenCounters,
    pub total_unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedNode {
    pub rows: Vec<crate::usage_normalize::ModelUsageRow>,
    pub unknown: Vec<crate::usage_normalize::UnknownField>,
}

pub fn normalize_usage_node(
    node: &wefton_foundation::core_error::JsonValue,
    model_hint: Option<&str>,
) -> crate::usage_normalize::NormalizedNode {
    let mut unknown = Vec::new();
    let Some(map) = object_of(node) else {
        return NormalizedNode {
            rows: Vec::new(),
            unknown: vec![not_known("usage")],
        };
    };
    let breakdown: Option<Vec<&JsonMap>> = match map.get("models") {
        Some(JsonValue::Array(items)) => Some(items.iter().filter_map(object_of).collect()),
        _ => None,
    };
    let flat = breakdown.is_none();
    let node_unknown = marked_unknown(map);
    let mut rows = Vec::new();
    for source in breakdown.unwrap_or_else(|| vec![map]) {
        let model = match source.get("model") {
            None if flat => model_hint.and_then(known_model_name),
            None | Some(JsonValue::Null) => None,
            Some(value) => {
                let name = match value {
                    JsonValue::String(name) => known_model_name(name),
                    _ => None,
                };
                if name.is_none() {
                    unknown.push(not_known("model"));
                }
                name
            }
        };
        let counters = counters_of(source, false, node_unknown || marked_unknown(source));
        let reported =
            |field: &CounterField| aliases(field).iter().any(|key| source.contains_key(*key));
        let has_field = FIELDS.iter().any(reported) || reported(&CounterField::Total);
        if model.is_none() && !has_field && !marked_unknown(source) {
            continue;
        }
        for (field, name) in FIELDS.iter().zip(FIELD_NAMES) {
            if reported(field) && pick(source, field).is_none() {
                unknown.push(not_known(name));
            }
        }
        let total_unknown = counters.total_count.is_none();
        if total_unknown {
            unknown.push(not_known("total_tokens"));
        }
        rows.push(ModelUsageRow {
            model,
            counters,
            total_unknown,
        });
    }
    NormalizedNode { rows, unknown }
}

pub fn usage_identity(
    node: &wefton_foundation::core_error::JsonValue,
    event_id: Option<&str>,
    model_hint: Option<&str>,
) -> String {
    let reported = |value: Option<&JsonValue>| match value {
        Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
        _ => None,
    };
    let map = object_of(node);
    let response_id = map.and_then(|map| {
        reported(map.get("response_id")).or_else(|| {
            map.get("message")
                .and_then(object_of)
                .and_then(|message| reported(message.get("response_id")))
        })
    });
    if let Some(id) = event_id
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .or(response_id)
    {
        return id;
    }
    let flat = map.is_some_and(|map| !map.contains_key("models") && !map.contains_key("model"));
    let hint = if flat {
        model_hint.and_then(known_model_name).unwrap_or_default()
    } else {
        String::new()
    };
    let payload = if exceeds_json_depth(node, None) {
        NOT_KNOWN.to_string()
    } else {
        canonical_json(node)
    };
    format!("{payload}|{hint}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAccumulator {
    seen: BTreeSet<String>,
    rows: Vec<crate::usage_normalize::ModelUsageRow>,
    unknown: Vec<UnknownField>,
    incomplete: bool,
}

pub fn usage_accumulator() -> crate::usage_normalize::UsageAccumulator {
    UsageAccumulator {
        seen: BTreeSet::new(),
        rows: Vec::new(),
        unknown: Vec::new(),
        incomplete: false,
    }
}

pub fn accumulate(
    accumulator: &mut crate::usage_normalize::UsageAccumulator,
    node: &wefton_foundation::core_error::JsonValue,
    model_hint: Option<&str>,
    event_id: Option<&str>,
) {
    if !accumulator
        .seen
        .insert(usage_identity(node, event_id, model_hint))
    {
        return;
    }
    let parsed = normalize_usage_node(node, model_hint);
    for row in parsed.rows {
        match accumulator
            .rows
            .iter_mut()
            .find(|bucket| bucket.model == row.model)
        {
            Some(bucket) => {
                let (sum, part) = (&mut bucket.counters, &row.counters);
                sum.input_count = add(sum.input_count, part.input_count);
                sum.output_count = add(sum.output_count, part.output_count);
                sum.cache_read_count = add(sum.cache_read_count, part.cache_read_count);
                sum.cache_write_count = add(sum.cache_write_count, part.cache_write_count);
                sum.total_count = add(sum.total_count, part.total_count);
                bucket.total_unknown = sum.total_count.is_none();
            }
            None => accumulator.rows.push(row),
        }
    }
    accumulator.unknown.extend(parsed.unknown);
}

pub fn mark_incomplete(accumulator: &mut crate::usage_normalize::UsageAccumulator) {
    accumulator.incomplete = true;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccumulatedUsage {
    pub usage: Option<crate::usage_normalize::NormalizedCounters>,
    pub usage_by_model: Vec<crate::usage_normalize::ModelUsageRow>,
    pub unknown: Vec<crate::usage_normalize::UnknownField>,
}

pub fn accumulated_usage(
    accumulator: &crate::usage_normalize::UsageAccumulator,
) -> crate::usage_normalize::AccumulatedUsage {
    let mut unknown: Vec<UnknownField> = accumulator
        .unknown
        .iter()
        .map(|field| not_known(&field.field))
        .collect();
    if accumulator.rows.is_empty() {
        return AccumulatedUsage {
            usage: None,
            usage_by_model: Vec::new(),
            unknown,
        };
    }
    let usage_by_model: Vec<ModelUsageRow> = accumulator
        .rows
        .iter()
        .map(|row| {
            let total_count = row.counters.total_count.filter(|_| !accumulator.incomplete);
            let counters = TokenCounters {
                total_count,
                ..row.counters
            };
            ModelUsageRow {
                model: row.model.clone(),
                counters,
                total_unknown: total_count.is_none(),
            }
        })
        .collect();
    let sum = |field: fn(&TokenCounters) -> Option<u64>| {
        usage_by_model
            .iter()
            .try_fold(0, |total, row| add(Some(total), field(&row.counters)))
    };
    let counters = TokenCounters {
        input_count: sum(|counters| counters.input_count),
        output_count: sum(|counters| counters.output_count),
        cache_read_count: sum(|counters| counters.cache_read_count),
        cache_write_count: sum(|counters| counters.cache_write_count),
        total_count: sum(|counters| counters.total_count),
    };
    let total_unknown = counters.total_count.is_none();
    if total_unknown {
        unknown.push(not_known("total_tokens"));
    }
    AccumulatedUsage {
        usage: Some(NormalizedCounters {
            counters,
            total_unknown,
        }),
        usage_by_model,
        unknown,
    }
}

pub fn named_models(rows: &[crate::usage_normalize::ModelUsageRow]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in rows
        .iter()
        .filter_map(|row| row.model.as_deref().and_then(known_model_name))
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn aliases(field: &CounterField) -> &'static [&'static str] {
    match field {
        CounterField::Input => &["input_tokens", "inputTokens", "input", "prompt_tokens"],
        CounterField::Output => &[
            "output_tokens",
            "outputTokens",
            "output",
            "completion_tokens",
        ],
        CounterField::CacheRead => &[
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
            "cacheReadTokens",
            "cachedReadTokens",
            "cachedInputTokens",
            "cached_input_tokens",
            "cacheRead",
        ],
        CounterField::CacheWrite => &[
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_tokens",
            "cacheWriteTokens",
            "cachedWriteTokens",
            "cacheWrite",
        ],
        CounterField::Total => &["total_tokens", "totalTokens"],
    }
}

fn not_known(field: &str) -> UnknownField {
    UnknownField {
        field: field.to_string(),
        reason: NOT_KNOWN.to_string(),
    }
}

fn object_of(value: &JsonValue) -> Option<&JsonMap> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn marked_unknown(map: &JsonMap) -> bool {
    matches!(map.get("total_unknown"), Some(JsonValue::Bool(true)))
}

fn safe_count(value: Option<&JsonValue>) -> Option<u64> {
    let count = match value? {
        JsonValue::Number(JsonNumber::Unsigned(count)) => *count,
        JsonValue::Number(JsonNumber::Signed(count)) => u64::try_from(*count).ok()?,
        JsonValue::Number(JsonNumber::Float(count))
            if count.fract() == 0.0 && *count >= 0.0 && *count <= MAX_SAFE as f64 =>
        {
            *count as u64
        }
        _ => return None,
    };
    (count <= MAX_SAFE).then_some(count)
}

fn pick(map: &JsonMap, field: &CounterField) -> Option<u64> {
    aliases(field)
        .iter()
        .find_map(|key| safe_count(map.get(*key)))
}

fn add(sum: Option<u64>, value: Option<u64>) -> Option<u64> {
    sum?.checked_add(value?).filter(|total| *total <= MAX_SAFE)
}

fn counters_of(map: &JsonMap, disjoint: bool, total_unknown: bool) -> TokenCounters {
    let [input, output, direct_cache_read, cache_write] = FIELDS.map(|field| pick(map, &field));
    let cache_read = direct_cache_read.or_else(|| {
        ["prompt_tokens_details", "input_tokens_details"]
            .iter()
            .find_map(|key| {
                let details = map.get(*key).and_then(object_of)?;
                safe_count(details.get("cached_tokens"))
            })
    });
    let cache_known = cache_read.is_some() || cache_write.is_some();
    let derived = if disjoint {
        add(add(add(input, output), cache_read), cache_write)
    } else if cache_known {
        None
    } else {
        add(input, output)
    };
    let total = pick(map, &CounterField::Total)
        .or(derived)
        .filter(|_| !total_unknown);
    TokenCounters {
        input_count: input,
        output_count: output,
        cache_read_count: cache_read,
        cache_write_count: cache_write,
        total_count: total,
    }
}

fn canonical_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(JsonNumber::Signed(number)) => number.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(number)) => number.to_string(),
        JsonValue::Number(JsonNumber::Float(number)) if number.is_finite() => number.to_string(),
        JsonValue::Number(JsonNumber::Float(_)) => "null".to_string(),
        JsonValue::String(text) => quoted(text),
        JsonValue::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        JsonValue::Object(map) => {
            let items: Vec<String> = map
                .iter()
                .map(|(key, item)| format!("{}:{}", quoted(key), canonical_json(item)))
                .collect();
            format!("{{{}}}", items.join(","))
        }
    }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if u32::from(ch) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
