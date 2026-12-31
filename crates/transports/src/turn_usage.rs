//! Per-turn token usage from structured-CLI runtime payloads.
//!
//! Each runtime reports its own shape (a declared `usage` field or a stream
//! `usage` record). This parser normalizes the documented counter aliases to
//! [`TokenCounters`] without ever deriving tokens from allowance percentages
//! and without ever producing 0 for a missing count: a payload with no
//! counters yields `None` (unknown), never `Some` with zeros.

use std::collections::BTreeMap;
use wefton_contracts::turn_contract::TurnUsage;
use wefton_contracts::usage_records::TokenCounters;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// Upper bound on the usage payload bytes the parser inspects. Past the cap
/// the payload counts as not reported (unknown), never truncated into a
/// partial count.
pub const MAX_USAGE_PAYLOAD_BYTES: usize = 64 * 1024;

const MAX_SAFE: u64 = 9_007_199_254_740_991;

/// Runtime id for a OneShot manifest, from its declared executable. The host
/// overwrites this with the selected runtime id (exact); this mapping is the
/// transport's best evidence when the host has not filled it yet.
pub fn source_for_manifest(manifest: &JsonValue) -> &'static str {
    let executable = match manifest {
        JsonValue::Object(fields) => match fields.get("executable") {
            Some(JsonValue::String(exe)) => exe.as_str(),
            _ => "",
        },
        _ => "",
    };
    match executable {
        "muse" => "meta.muse",
        "pi" => "pi.pi",
        "grok" => "xai.grok",
        "/opt/wefton/antigravity" => "google.agy",
        _ => "structured-cli",
    }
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

fn pick(map: &BTreeMap<String, JsonValue>, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| safe_count(map.get(*key)))
}

fn known_model_name(value: &str) -> Option<String> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte);
    ((1..=128).contains(&value.len()) && value.bytes().all(allowed)).then(|| value.to_string())
}

/// A reported model without counters: the turn really ran with this
/// model (the program said so), but reported no per-turn token counts.
/// Counters stay unknown (`None`); only the model is known. `None`
/// when the name is unusable or the source is blank.
pub fn reported_model_only(model: &str, source: &str) -> Option<TurnUsage> {
    let source = source.trim();
    if source.is_empty() || source.len() > 256 {
        return None;
    }
    known_model_name(model).map(|model| TurnUsage {
        counters: TokenCounters {
            input_count: None,
            output_count: None,
            cache_read_count: None,
            cache_write_count: None,
            total_count: None,
        },
        source: source.to_string(),
        model: Some(model),
        providers: Vec::new(),
        reasoning_count: None,
        requests: None,
    })
}

fn sum_safe(acc: Option<u64>, val: Option<u64>) -> Option<u64> {
    match (acc, val) {
        (Some(a), Some(b)) => a.checked_add(b).filter(|t| *t <= MAX_SAFE),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn parse_models_usage(
    items: &[JsonValue],
    top_calls: Option<u64>,
    model_hint: Option<&str>,
    source: &str,
) -> Option<TurnUsage> {
    if items.is_empty() {
        return None;
    }
    let mut input: Option<u64> = None;
    let mut output: Option<u64> = None;
    let mut cache_read: Option<u64> = None;
    let mut cache_write: Option<u64> = None;
    let mut total: Option<u64> = None;
    let mut reasoning: Option<u64> = None;
    let mut calls: Option<u64> = None;
    let mut seen_models: Vec<String> = Vec::new();
    let mut saw_any_counter = false;
    for item in items {
        let JsonValue::Object(map) = item else {
            continue;
        };
        let m_in = pick(
            map,
            &["input_tokens", "inputTokens", "input", "prompt_tokens"],
        );
        let m_out = pick(
            map,
            &[
                "output_tokens",
                "outputTokens",
                "output",
                "completion_tokens",
            ],
        );
        let m_cr = pick(
            map,
            &[
                "cached_tokens",
                "cache_read_input_tokens",
                "cacheReadInputTokens",
                "cache_read_tokens",
                "cacheReadTokens",
                "cachedReadTokens",
                "cachedInputTokens",
                "cached_input_tokens",
                "cacheRead",
            ],
        );
        let m_cw = pick(
            map,
            &[
                "cache_creation_input_tokens",
                "cacheCreationInputTokens",
                "cache_write_tokens",
                "cacheWriteTokens",
                "cachedWriteTokens",
                "cacheWrite",
            ],
        );
        let m_tot = pick(map, &["total_tokens", "totalTokens"]);
        let m_reason = pick(map, &["reasoning_tokens", "reasoningTokens", "reasoning"]);
        let m_calls = pick(map, &["calls", "requests"]);
        if m_in.is_some()
            || m_out.is_some()
            || m_cr.is_some()
            || m_cw.is_some()
            || m_tot.is_some()
            || m_reason.is_some()
        {
            saw_any_counter = true;
        }
        input = sum_safe(input, m_in);
        output = sum_safe(output, m_out);
        cache_read = sum_safe(cache_read, m_cr);
        cache_write = sum_safe(cache_write, m_cw);
        total = sum_safe(total, m_tot);
        reasoning = sum_safe(reasoning, m_reason);
        calls = sum_safe(calls, m_calls);
        if let Some(JsonValue::String(name)) = map.get("model")
            && let Some(valid) = known_model_name(name)
            && !seen_models.contains(&valid)
        {
            seen_models.push(valid);
        }
    }
    if !saw_any_counter {
        return None;
    }
    let model = model_hint.and_then(known_model_name).or_else(|| {
        if seen_models.len() == 1 {
            seen_models.into_iter().next()
        } else {
            None
        }
    });
    Some(TurnUsage {
        counters: TokenCounters {
            input_count: input,
            output_count: output,
            cache_read_count: cache_read,
            cache_write_count: cache_write,
            total_count: total,
        },
        source: source.to_string(),
        model,
        providers: Vec::new(),
        reasoning_count: reasoning,
        requests: calls.or(top_calls),
    })
}

fn payload_len(value: &JsonValue) -> usize {
    match value {
        JsonValue::Null => 4,
        JsonValue::Bool(_) => 5,
        JsonValue::Number(_) => 24,
        JsonValue::String(s) => s.len() + 2,
        JsonValue::Array(items) => 2 + items.iter().map(payload_len).sum::<usize>() + items.len(),
        JsonValue::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| k.len() + 1 + payload_len(v))
                .sum::<usize>()
                + map.len()
        }
    }
}

/// Normalize one runtime usage payload to per-turn counters.
///
/// Returns `None` when the payload carries no token counters (for example a
/// Muse `run_usage` with only allowance percentages), when it exceeds
/// [`MAX_USAGE_PAYLOAD_BYTES`], or when every counter is missing or invalid.
/// Never returns zeros for missing counts and never reads percentage fields.
pub fn parse_turn_usage(
    payload: &JsonValue,
    model: Option<&str>,
    source: &str,
) -> Option<TurnUsage> {
    if payload_len(payload) > MAX_USAGE_PAYLOAD_BYTES {
        return None;
    }
    let JsonValue::Object(map) = payload else {
        return None;
    };
    let source = source.trim();
    if source.is_empty() || source.len() > 256 {
        return None;
    }
    let input = pick(
        map,
        &["input_tokens", "inputTokens", "input", "prompt_tokens"],
    );
    let output = pick(
        map,
        &[
            "output_tokens",
            "outputTokens",
            "output",
            "completion_tokens",
        ],
    );
    let cache_read = pick(
        map,
        &[
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
            "cacheReadTokens",
            "cachedReadTokens",
            "cachedInputTokens",
            "cached_input_tokens",
            "cacheRead",
        ],
    )
    .or_else(|| {
        ["prompt_tokens_details", "input_tokens_details"]
            .iter()
            .find_map(|key| {
                let JsonValue::Object(details) = map.get(*key)? else {
                    return None;
                };
                safe_count(details.get("cached_tokens"))
            })
    });
    let cache_write = pick(
        map,
        &[
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_tokens",
            "cacheWriteTokens",
            "cachedWriteTokens",
            "cacheWrite",
        ],
    );
    let reasoning =
        pick(map, &["reasoning_tokens", "reasoningTokens", "reasoning"]).or_else(|| {
            ["completion_tokens_details", "output_tokens_details"]
                .iter()
                .find_map(|key| {
                    let JsonValue::Object(details) = map.get(*key)? else {
                        return None;
                    };
                    safe_count(details.get("reasoning_tokens"))
                })
        });
    let requests = pick(map, &["calls", "requests"]);
    let reported_total = pick(map, &["total_tokens", "totalTokens"]);
    if input.is_none()
        && output.is_none()
        && cache_read.is_none()
        && cache_write.is_none()
        && reported_total.is_none()
        && reasoning.is_none()
    {
        if let Some(JsonValue::Array(models)) = map.get("models") {
            return parse_models_usage(models, requests, model, source);
        }
        return None;
    }
    // Total is the reported total when present; otherwise the sum of the two
    // disjoint sides when no cache side is known (mirroring the usage-rules
    // normalizer). With any cache counter known the total stays unknown
    // rather than guessing how the runtime folds cache into its total.
    let cache_known = cache_read.is_some() || cache_write.is_some();
    let derived = if cache_known {
        None
    } else {
        match (input, output) {
            (Some(a), Some(b)) => a.checked_add(b).filter(|t| *t <= MAX_SAFE),
            _ => None,
        }
    };
    let total = reported_total.or(derived);
    Some(TurnUsage {
        counters: TokenCounters {
            input_count: input,
            output_count: output,
            cache_read_count: cache_read,
            cache_write_count: cache_write,
            total_count: total,
        },
        source: source.to_string(),
        model: model.and_then(known_model_name),
        providers: Vec::new(),
        reasoning_count: reasoning,
        requests,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
        JsonValue::Object(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }

    fn num(n: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(n))
    }

    #[test]
    fn counters_record_with_source_and_model() {
        let payload = obj(vec![
            ("input_tokens", num(120)),
            ("output_tokens", num(45)),
            ("cache_read_input_tokens", num(10)),
            ("cache_creation_input_tokens", num(5)),
            ("total_tokens", num(180)),
        ]);
        let usage = parse_turn_usage(&payload, Some("muse-spark-1.3"), "meta.muse").unwrap();
        assert_eq!(usage.counters.input_count, Some(120));
        assert_eq!(usage.counters.output_count, Some(45));
        assert_eq!(usage.counters.cache_read_count, Some(10));
        assert_eq!(usage.counters.cache_write_count, Some(5));
        assert_eq!(usage.counters.total_count, Some(180));
        assert_eq!(usage.source, "meta.muse");
        assert_eq!(usage.model.as_deref(), Some("muse-spark-1.3"));
    }

    #[test]
    fn openai_api_usage_details_record_cached_input() {
        let payload = obj(vec![
            ("prompt_tokens", num(100)),
            ("completion_tokens", num(20)),
            (
                "prompt_tokens_details",
                obj(vec![("cached_tokens", num(80))]),
            ),
        ]);
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.input_count, Some(100));
        assert_eq!(usage.counters.output_count, Some(20));
        assert_eq!(usage.counters.cache_read_count, Some(80));
    }

    #[test]
    fn cached_read_tokens_are_recorded() {
        let payload = obj(vec![
            ("inputTokens", num(100)),
            ("cachedReadTokens", num(40)),
            ("cachedWriteTokens", num(5)),
        ]);
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.cache_read_count, Some(40));
        assert_eq!(usage.counters.cache_write_count, Some(5));
    }

    #[test]
    fn cached_input_tokens_snake_case_is_recorded() {
        let payload = obj(vec![
            ("input_tokens", num(10)),
            ("cached_input_tokens", num(4)),
        ]);
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.cache_read_count, Some(4));
    }

    #[test]
    fn allowance_only_is_unknown_never_zero() {
        let payload = obj(vec![(
            "allowance",
            obj(vec![(
                "window",
                obj(vec![
                    ("usedPercent", num(8)),
                    ("resetsAtMs", num(1795322249000)),
                ]),
            )]),
        )]);
        assert_eq!(parse_turn_usage(&payload, None, "meta.muse"), None);
    }

    #[test]
    fn camel_case_aliases_parse() {
        let payload = obj(vec![("inputTokens", num(7)), ("outputTokens", num(3))]);
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.input_count, Some(7));
        assert_eq!(usage.counters.output_count, Some(3));
        // No cache sides known: total is the disjoint sum.
        assert_eq!(usage.counters.total_count, Some(10));
    }

    #[test]
    fn missing_sides_stay_none_never_zero() {
        let payload = obj(vec![("input_tokens", num(9))]);
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.input_count, Some(9));
        assert_eq!(usage.counters.output_count, None);
        assert_eq!(usage.counters.total_count, None);
    }

    #[test]
    fn payload_over_cap_is_unknown() {
        let big = "x".repeat(MAX_USAGE_PAYLOAD_BYTES + 1);
        let payload = obj(vec![
            ("input_tokens", num(1)),
            ("note", JsonValue::String(big)),
        ]);
        assert_eq!(parse_turn_usage(&payload, None, "test.stub"), None);
    }

    #[test]
    fn payload_at_cap_parses() {
        // Build a payload just under the cap: input counter plus padding.
        let mut pad_len = MAX_USAGE_PAYLOAD_BYTES.saturating_sub(200);
        let payload = loop {
            let candidate = obj(vec![
                ("input_tokens", num(1)),
                ("note", JsonValue::String("x".repeat(pad_len))),
            ]);
            if payload_len(&candidate) <= MAX_USAGE_PAYLOAD_BYTES {
                break candidate;
            }
            pad_len = pad_len.saturating_sub(512);
        };
        let usage = parse_turn_usage(&payload, None, "test.stub").unwrap();
        assert_eq!(usage.counters.input_count, Some(1));
    }

    #[test]
    fn muse_run_usage_models_array_parses_all_five_numbers() {
        // Exact run_usage payload shape from crates/transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl:47
        let payload = obj(vec![
            ("calls", num(2)),
            (
                "allowance",
                obj(vec![(
                    "window",
                    obj(vec![
                        ("used_percent", num(0)),
                        ("resets_at_ms", num(1797380747000)),
                    ]),
                )]),
            ),
            (
                "models",
                JsonValue::Array(vec![obj(vec![
                    ("model", JsonValue::String("muse-wonder-1.0".into())),
                    ("calls", num(2)),
                    ("input_tokens", num(71432)),
                    ("cached_tokens", num(34676)),
                    ("output_tokens", num(802)),
                    ("reasoning_tokens", num(682)),
                ])]),
            ),
        ]);
        let usage = parse_turn_usage(&payload, None, "meta.muse").unwrap();
        assert_eq!(usage.counters.input_count, Some(71432));
        assert_eq!(usage.counters.cache_read_count, Some(34676));
        assert_eq!(usage.counters.output_count, Some(802));
        assert_eq!(usage.reasoning_count, Some(682));
        assert_eq!(usage.requests, Some(2));
        assert_eq!(usage.model.as_deref(), Some("muse-wonder-1.0"));
        assert_eq!(usage.source, "meta.muse");
    }

    #[test]
    fn muse_run_usage_multi_model_sums_safely() {
        let payload = obj(vec![
            ("calls", num(5)),
            (
                "models",
                JsonValue::Array(vec![
                    obj(vec![
                        ("model", JsonValue::String("muse-a".into())),
                        ("calls", num(2)),
                        ("input_tokens", num(100)),
                        ("cached_tokens", num(60)),
                        ("output_tokens", num(20)),
                        ("reasoning_tokens", num(10)),
                    ]),
                    obj(vec![
                        ("model", JsonValue::String("muse-b".into())),
                        ("calls", num(3)),
                        ("input_tokens", num(200)),
                        ("cached_tokens", num(140)),
                        ("output_tokens", num(40)),
                        ("reasoning_tokens", num(15)),
                    ]),
                ]),
            ),
        ]);
        let usage = parse_turn_usage(&payload, Some("muse-a"), "meta.muse").unwrap();
        assert_eq!(usage.counters.input_count, Some(300));
        assert_eq!(usage.counters.cache_read_count, Some(200));
        assert_eq!(usage.counters.output_count, Some(60));
        assert_eq!(usage.reasoning_count, Some(25));
        assert_eq!(usage.requests, Some(5));
        assert_eq!(usage.model.as_deref(), Some("muse-a"));
    }

    #[test]
    fn muse_run_usage_empty_models_allowance_only_stays_none() {
        let payload = obj(vec![
            ("allowance", obj(vec![("used_percent", num(5))])),
            ("models", JsonValue::Array(vec![])),
        ]);
        assert_eq!(parse_turn_usage(&payload, None, "meta.muse"), None);
    }
}
