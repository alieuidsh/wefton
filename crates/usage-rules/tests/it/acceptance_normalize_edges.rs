pub use crate::normalize_fixture as fixture;

use fixture::*;
use wefton_contracts::usage_records::TokenIntervalCoverage;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_usage_rules::token_interval::{
    aggregate_tokens, interval_completeness, interval_contributions, interval_totals,
    select_interval,
};
use wefton_usage_rules::usage_normalize::{
    CounterSchema, accumulate, accumulated_usage, known_model_name, mark_incomplete, named_models,
    normalize_counters, normalize_usage_node, usage_accumulator, usage_identity,
};

#[test]
fn edge_select_interval_previous_cases() {
    let first = snap("proj-s16b", vec![c1()], Some(cursor(0)), Some(cursor(2)));
    let interval = select_interval(&first, Some(&cursor(1)));
    assert_eq!(sequences(&interval), (Some(1), Some(2)));
    assert!(matches!(interval.coverage, TokenIntervalCoverage::Complete));
    let zero = select_interval(&first, Some(&cursor(0)));
    assert_eq!(sequences(&zero), (Some(0), Some(2)));
    for identity in ["", " ", "コード"] {
        let odd = cursor_in(identity, 1);
        let unknown = select_interval(&first, Some(&odd));
        assert!(
            matches!(unknown.coverage, TokenIntervalCoverage::Unknown),
            "{identity}"
        );
        assert!(!unknown.reasons.is_empty(), "{identity}");
    }
}

#[test]
fn edge_select_interval_snapshot_cases() {
    for project in ["", " ", "コード", "proj-s16b"] {
        let snapshot = snap(project, vec![c1()], Some(cursor(0)), Some(cursor(1)));
        let interval = select_interval(&snapshot, None);
        assert_eq!(sequences(&interval), (Some(0), Some(1)), "{project}");
        assert!(
            matches!(interval.coverage, TokenIntervalCoverage::Unavailable),
            "{project}"
        );
    }
    let empty = snap("proj-s16b", Vec::new(), Some(cursor(0)), Some(cursor(1)));
    let none = select_interval(&empty, None);
    assert_eq!(sequences(&none), (Some(0), Some(1)));
    let zero = snap("proj-s16b", Vec::new(), Some(cursor(0)), Some(cursor(0)));
    assert_eq!(sequences(&select_interval(&zero, None)), (Some(0), Some(0)));
    let doubled = snap(
        "proj-s16b",
        vec![c1(), c1()],
        Some(cursor(0)),
        Some(cursor(1)),
    );
    assert_eq!(
        sequences(&select_interval(&doubled, None)),
        (Some(0), Some(1))
    );
    let ghost = snap(
        "proj-s16b",
        vec![c1()],
        Some(cursor_in("ghost", 0)),
        Some(cursor(1)),
    );
    assert!(matches!(
        select_interval(&ghost, None).coverage,
        TokenIntervalCoverage::Unknown
    ));
    let missing = snap("proj-s16b", vec![c1()], None, Some(cursor(1)));
    let unknown = select_interval(&missing, None);
    assert!(matches!(unknown.coverage, TokenIntervalCoverage::Unknown));
    assert!(!unknown.reasons.is_empty());
    let mut old = snap("proj-s16b", vec![c1()], Some(cursor(0)), Some(cursor(1)));
    old.observed_at_utc = before_epoch(1);
    assert_eq!(sequences(&select_interval(&old, None)), (Some(0), Some(1)));
}

#[test]
fn edge_contrib_interval_cases() {
    let snapshot = snap("proj-s16b", vec![c1()], Some(cursor(0)), Some(cursor(1)));
    assert_eq!(
        ids(&interval_contributions(&snapshot, &interval(0, 1))),
        ["c1"]
    );
    let plain = window_at(Some(cursor(0)), cursor(1));
    assert_eq!(ids(&interval_contributions(&snapshot, &plain)), ["c1"]);
    for identity in ["", " ", "コード"] {
        let lower = window_at(Some(cursor_in(identity, 0)), cursor(1));
        assert_eq!(
            ids(&interval_contributions(&snapshot, &lower)),
            ["c1"],
            "{identity}"
        );
    }
    let open = window_at(None, cursor(1));
    assert_eq!(ids(&interval_contributions(&snapshot, &open)), ["c1"]);
    let zero = window_at(None, cursor(0));
    let staged = snap(
        "proj-s16b",
        vec![contrib_full("c0", 0, "R")],
        Some(cursor(0)),
        Some(cursor(0)),
    );
    assert_eq!(ids(&interval_contributions(&staged, &zero)), ["c0"]);
    let mut extra = window_at(Some(cursor(0)), cursor(1));
    extra.reasons = vec!["mystery".to_string()];
    assert_eq!(ids(&interval_contributions(&snapshot, &extra)), ["c1"]);
    let ghost = window_at(Some(cursor(0)), cursor_in("ghost", 1));
    assert!(interval_contributions(&snapshot, &ghost).is_empty());
    let same = interval(2, 2);
    let pair = snap(
        "proj-s16b",
        vec![c1(), contrib_full("c2", 2, "S")],
        Some(cursor(0)),
        Some(cursor(2)),
    );
    assert!(interval_contributions(&pair, &same).is_empty());
}

#[test]
fn edge_contrib_interval_bound_sides() {
    let staged = snap(
        "proj-s16b",
        vec![contrib_full("c0", 0, "R"), c1(), contrib_full("c2", 2, "R")],
        Some(cursor(0)),
        Some(cursor(2)),
    );
    let window = interval(0, 1);
    let members = interval_contributions(&staged, &window);
    assert_eq!(ids(&members), ["c1"]);
    assert!(members.iter().all(|member| member.cursor.sequence != 0));
    assert!(members.iter().all(|member| member.cursor.sequence != 2));
}

#[test]
fn edge_contrib_snapshot_cases() {
    let window = interval(0, 1);
    for project in ["", " ", "コード", "proj-s16b"] {
        let snapshot = snap(project, vec![c1()], Some(cursor(0)), Some(cursor(1)));
        assert_eq!(
            ids(&interval_contributions(&snapshot, &window)),
            ["c1"],
            "{project}"
        );
    }
    let empty = snap("proj-s16b", Vec::new(), Some(cursor(0)), Some(cursor(1)));
    assert!(interval_contributions(&empty, &window).is_empty());
    let staged = snap(
        "proj-s16b",
        vec![contrib_full("c0", 0, "R")],
        Some(cursor(0)),
        Some(cursor(0)),
    );
    let from_start = window_at(None, cursor(0));
    assert_eq!(ids(&interval_contributions(&staged, &from_start)), ["c0"]);
    let retained = snap("proj-s16b", vec![c1()], None, Some(cursor(1)));
    assert_eq!(ids(&interval_contributions(&retained, &window)), ["c1"]);
    let mut noted = c1();
    noted.completeness.other_reasons = vec!["mystery".to_string()];
    let recorded = snap("proj-s16b", vec![noted], Some(cursor(0)), Some(cursor(1)));
    assert_eq!(ids(&interval_contributions(&recorded, &window)), ["c1"]);
    let renamed = snap(
        "proj-s16b",
        vec![contrib_full("zx-99", 1, "R")],
        Some(cursor(0)),
        Some(cursor(1)),
    );
    assert_eq!(ids(&interval_contributions(&renamed, &window)), ["zx-99"]);
    let mut old = snap("proj-s16b", vec![c1()], Some(cursor(0)), Some(cursor(1)));
    old.observed_at_utc = before_epoch(1);
    assert_eq!(ids(&interval_contributions(&old, &window)), ["c1"]);
}

#[test]
fn edge_aggregate_token_cases() {
    for runtime in ["", " ", "コード"] {
        let summary = aggregate_tokens(&interval(0, 1), &[contrib_full("c1", 1, runtime)]);
        assert_eq!(summary.groups.len(), 1, "{runtime}");
        assert_eq!(summary.groups[0].runtime.as_str(), runtime, "{runtime}");
    }
    let empty = aggregate_tokens(&interval(0, 1), &[]);
    assert!(empty.groups.is_empty());
    let repeated = aggregate_tokens(&interval(0, 1), &[c1(), c1()]);
    assert_eq!(repeated.groups.len(), 1);
    assert_eq!(
        (repeated.groups[0].turns, repeated.groups[0].total),
        (1, Some(24))
    );
    let mut noted = c1();
    noted.task_id = Some("t".to_string());
    noted.completeness.other_reasons = vec!["mystery".to_string()];
    let tagged = aggregate_tokens(&interval(0, 1), &[noted]);
    assert_eq!(tagged.groups.len(), 1);
    assert_eq!(tagged.groups[0].runtime.as_str(), "R");
    let renamed = aggregate_tokens(&interval(0, 1), &[contrib_full("zx-99", 1, "R")]);
    assert_eq!(renamed.groups.len(), 1);
    let mut old = c1();
    old.event_at = before_epoch(5);
    let aged = aggregate_tokens(&interval(0, 1), &[old]);
    assert_eq!(aged.groups[0].total, Some(12));
}

#[test]
fn edge_interval_totals_cases() {
    let none = interval_totals(&[]);
    assert_eq!(
        (none.input_count, none.output_count, none.total_count),
        (Some(0), Some(0), Some(0))
    );
    for runtime in ["", " ", "コード"] {
        let totals = interval_totals(&[contrib_full("c1", 1, runtime)]);
        assert_eq!(
            (totals.input_count, totals.output_count, totals.total_count),
            (Some(10), Some(2), Some(12)),
            "{runtime}"
        );
    }
    let zero = interval_totals(&[contrib_full("c0", 0, "R")]);
    assert_eq!(zero.total_count, Some(12));
    let mut noted = c1();
    noted.task_id = Some("t".to_string());
    noted.completeness.other_reasons = vec!["mystery".to_string()];
    assert_eq!(interval_totals(&[noted]).total_count, Some(12));
    let renamed = interval_totals(&[contrib_full("zx-99", 1, "R")]);
    assert_eq!(renamed.total_count, Some(12));
    let doubled = interval_totals(&[c1(), c1()]);
    assert_eq!(
        (
            doubled.input_count,
            doubled.output_count,
            doubled.total_count
        ),
        (Some(20), Some(4), Some(24))
    );
    let mut old = c1();
    old.event_at = before_epoch(5);
    assert_eq!(interval_totals(&[old]).total_count, Some(12));
}

#[test]
fn edge_interval_completeness_cases() {
    let none = interval_completeness(&[]);
    assert_eq!(
        (none.total_unknown, none.components_complete),
        (false, true)
    );
    assert!(none.coverage_reasons.is_empty());
    let valid = interval_completeness(&[c1()]);
    assert_eq!(
        (valid.total_unknown, valid.components_complete),
        (false, true)
    );
    for runtime in ["", " ", "コード"] {
        let same = interval_completeness(&[contrib_full("c1", 1, runtime)]);
        assert_eq!(
            (same.total_unknown, same.components_complete),
            (false, true),
            "{runtime}"
        );
    }
    let zero = interval_completeness(&[contrib_full("c0", 0, "R")]);
    assert!(!zero.total_unknown);
    let mut noted = c1();
    noted.completeness.other_reasons = vec!["mystery".to_string()];
    let carried = interval_completeness(&[noted]);
    assert_eq!(carried.other_reasons, ["mystery".to_string()]);
    let renamed = interval_completeness(&[contrib_full("zx-99", 1, "R")]);
    assert!(!renamed.total_unknown);
    let twice = interval_completeness(&[c1(), c1()]);
    assert_eq!(
        (twice.total_unknown, twice.components_complete),
        (false, true)
    );
    let mut old = c1();
    old.event_at = before_epoch(5);
    assert!(!interval_completeness(&[old]).total_unknown);
}

#[test]
fn edge_normalize_counters_shapes() {
    for value in [s(""), s("   "), s("evt-1"), s("日本語")] {
        assert!(normalize_counters(&value, None).is_none());
    }
    let negative = JsonValue::Number(JsonNumber::Signed(-1));
    assert!(normalize_counters(&negative, None).is_none());
    let empty_object = normalize_counters(&obj(&[]), None).expect("object");
    assert_eq!(
        tuple(&empty_object.counters),
        [None, None, None, None, None]
    );
    assert!(empty_object.total_unknown);
    assert!(normalize_counters(&JsonValue::Array(Vec::new()), None).is_none());
    let zero =
        normalize_counters(&obj(&[("input", n(0)), ("output", n(0))]), None).expect("object");
    assert_eq!(zero.counters.total_count, Some(0));
    assert!(!zero.total_unknown);
    let dup = obj(&[
        ("input_tokens", n(1)),
        ("input", n(10)),
        ("output_tokens", n(2)),
    ]);
    let first = normalize_counters(&dup, None).expect("object");
    assert_eq!(first.counters.total_count, Some(3));
}

#[test]
fn edge_normalize_counters_max_safe() {
    for input in [9_007_199_254_740_990, 9_007_199_254_740_991] {
        let value = obj(&[("input", n(input)), ("output", n(2))]);
        let kept = normalize_counters(&value, None).expect("object");
        assert_eq!(kept.counters.input_count, Some(input), "{input}");
    }
}

#[test]
fn edge_normalize_counters_schema_case() {
    let value = obj(&[
        ("inputTokens", n(10)),
        ("outputTokens", n(2)),
        ("cacheReadTokens", n(5)),
        ("cacheWriteTokens", n(3)),
    ]);
    let full = normalize_counters(&value, Some(CounterSchema::DisjointComponents)).expect("object");
    assert_eq!(full.counters.total_count, Some(20));
    assert!(!full.total_unknown);
}

#[test]
fn edge_known_model_name_shapes() {
    assert_eq!(known_model_name(""), None);
    assert_eq!(known_model_name("   "), None);
    assert_eq!(known_model_name("0").as_deref(), Some("0"));
    assert_eq!(known_model_name("-1").as_deref(), Some("-1"));
    assert_eq!(known_model_name("モデル"), None);
}

#[test]
fn edge_known_model_name_length_sides() {
    let below = "a".repeat(127);
    assert_eq!(known_model_name(&below).as_deref(), Some(below.as_str()));
    let above = "a".repeat(129);
    assert_eq!(known_model_name(&above), None);
}

#[test]
fn edge_normalize_node_cases() {
    for node in [
        s(""),
        s(" "),
        JsonValue::Number(JsonNumber::Unsigned(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Bool(true),
        s("コード"),
    ] {
        assert!(normalize_usage_node(&node, None).rows.is_empty());
    }
    let partial = normalize_usage_node(&obj(&[("input_tokens", n(10))]), None);
    assert_eq!(partial.rows.len(), 1);
    assert_eq!(partial.rows[0].model, None);
    assert_eq!(partial.rows[0].counters.input_count, Some(10));
    assert_eq!(partial.rows[0].counters.total_count, None);
    assert!(partial.rows[0].total_unknown);
    let unknown = normalize_usage_node(&obj(&[("secret", s("x"))]), None);
    assert!(unknown.rows.is_empty());
    let repeated = normalize_usage_node(&total_unknown_node(&[("m1", 10, 2), ("m1", 3, 1)]), None);
    assert_eq!(repeated.rows.len(), 2);
    assert!(
        repeated
            .rows
            .iter()
            .all(|row| row.model.as_deref() == Some("m1"))
    );
}

#[test]
fn edge_normalize_node_max_safe() {
    let node = obj(&[
        ("input_tokens", n(9_007_199_254_740_990)),
        ("output_tokens", n(2)),
    ]);
    let below = normalize_usage_node(&node, None);
    assert_eq!(below.rows.len(), 1);
    assert_eq!(
        below.rows[0].counters.input_count,
        Some(9_007_199_254_740_990)
    );
    assert_eq!(below.rows[0].counters.total_count, None);
    assert!(below.rows[0].total_unknown);
    let node = obj(&[
        ("input_tokens", n(9_007_199_254_740_991)),
        ("output_tokens", n(2)),
    ]);
    let bound = normalize_usage_node(&node, None);
    assert_eq!(bound.rows.len(), 1);
    assert_eq!(
        bound.rows[0].counters.input_count,
        Some(9_007_199_254_740_991)
    );
    assert_eq!(bound.rows[0].counters.total_count, None);
    let node = obj(&[
        ("input_tokens", n(9_007_199_254_740_992)),
        ("output_tokens", n(2)),
    ]);
    let above = normalize_usage_node(&node, None);
    assert_eq!(above.rows.len(), 1);
    assert_eq!(above.rows[0].counters.input_count, None);
    assert_eq!(above.rows[0].counters.total_count, None);
}

#[test]
fn edge_accumulate_node_cases() {
    for node in [
        s(""),
        s(" "),
        JsonValue::Number(JsonNumber::Unsigned(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Bool(true),
        s("コード"),
    ] {
        let mut accumulator = usage_accumulator();
        accumulate(&mut accumulator, &node, None, None);
        assert!(accumulated_usage(&accumulator).usage.is_none());
    }
    let mut partial = usage_accumulator();
    accumulate(&mut partial, &obj(&[("input_tokens", n(10))]), None, None);
    let turn = accumulated_usage(&partial);
    let usage = turn.usage.expect("usage");
    assert_eq!(usage.counters.input_count, Some(10));
    assert_eq!(usage.counters.total_count, None);
    assert!(usage.total_unknown);
    let mut skipped = usage_accumulator();
    accumulate(&mut skipped, &obj(&[("secret", s("x"))]), None, None);
    assert!(accumulated_usage(&skipped).usage.is_none());
    let mut distinct = usage_accumulator();
    accumulate(&mut distinct, &with_message_id("r8"), None, None);
    accumulate(&mut distinct, &with_message_id("r9"), None, None);
    assert_eq!(
        accumulated_usage(&distinct)
            .usage
            .and_then(|usage| usage.counters.total_count),
        Some(24)
    );
}

#[test]
fn edge_accumulate_node_max_safe() {
    let node990 = obj(&[
        ("input_tokens", n(9_007_199_254_740_990)),
        ("output_tokens", n(2)),
    ]);
    let mut below = usage_accumulator();
    accumulate(&mut below, &node990, None, None);
    assert_eq!(
        accumulated_usage(&below)
            .usage
            .and_then(|usage| usage.counters.total_count),
        None
    );
    let node991 = obj(&[
        ("input_tokens", n(9_007_199_254_740_991)),
        ("output_tokens", n(2)),
    ]);
    let mut bound = usage_accumulator();
    accumulate(&mut bound, &node991, None, None);
    assert_eq!(
        accumulated_usage(&bound)
            .usage
            .and_then(|usage| usage.counters.total_count),
        None
    );
    let node992 = obj(&[
        ("input_tokens", n(9_007_199_254_740_992)),
        ("output_tokens", n(2)),
    ]);
    let mut above = usage_accumulator();
    accumulate(&mut above, &node992, None, None);
    assert_eq!(
        accumulated_usage(&above)
            .usage
            .and_then(|usage| usage.counters.total_count),
        None
    );
}

#[test]
fn edge_normalize_node_hint_cases() {
    let blank = normalize_usage_node(&io(10, 2), Some(""));
    assert_eq!(blank.rows.len(), 1);
    assert_eq!(blank.rows[0].model, None);
    let spaces = normalize_usage_node(&io(10, 2), Some("  "));
    assert_eq!(spaces.rows[0].model, None);
    let zero = normalize_usage_node(&io(10, 2), Some("0"));
    assert_eq!(zero.rows[0].model.as_deref(), Some("0"));
    let negative = normalize_usage_node(&io(10, 2), Some("-1"));
    assert_eq!(negative.rows[0].model.as_deref(), Some("-1"));
    let wide = normalize_usage_node(&io(10, 2), Some("モデル"));
    assert_eq!(wide.rows[0].model, None);
    for (hint, kept) in [
        ("a".repeat(127), true),
        ("a".repeat(128), true),
        ("a".repeat(129), false),
    ] {
        let node = normalize_usage_node(&io(10, 2), Some(hint.as_str()));
        assert_eq!(node.rows.len(), 1);
        assert_eq!(node.rows[0].model.is_some(), kept);
    }
}

#[test]
fn edge_accumulate_hint_cases() {
    for hint in ["", "  ", "モデル"] {
        let mut accumulator = usage_accumulator();
        accumulate(&mut accumulator, &io(10, 2), Some(hint), None);
        let turn = accumulated_usage(&accumulator);
        assert_eq!(turn.usage_by_model.len(), 1, "{hint}");
        assert_eq!(turn.usage_by_model[0].model, None, "{hint}");
    }
    for (hint, model) in [("0", "0"), ("-1", "-1")] {
        let mut accumulator = usage_accumulator();
        accumulate(&mut accumulator, &io(10, 2), Some(hint), None);
        let turn = accumulated_usage(&accumulator);
        assert_eq!(turn.usage_by_model[0].model.as_deref(), Some(model));
    }
    let mut unattributed = usage_accumulator();
    accumulate(&mut unattributed, &io(10, 2), None, None);
    let turn = accumulated_usage(&unattributed);
    assert_eq!(turn.usage_by_model[0].model, None);
    let mut bad = usage_accumulator();
    accumulate(&mut bad, &io(10, 2), Some("bad\ntext"), None);
    let turn = accumulated_usage(&bad);
    assert_eq!(turn.usage_by_model[0].model, None);
    for (hint, kept) in [
        ("a".repeat(127), true),
        ("a".repeat(128), true),
        ("a".repeat(129), false),
    ] {
        let mut accumulator = usage_accumulator();
        accumulate(&mut accumulator, &io(10, 2), Some(hint.as_str()), None);
        let turn = accumulated_usage(&accumulator);
        assert_eq!(turn.usage_by_model[0].model.is_some(), kept);
    }
}

#[test]
fn edge_accumulate_event_cases() {
    for event in ["", "  ", "0", "-1", "a\nb", "コード"] {
        let mut accumulator = usage_accumulator();
        let node = io(10, 2);
        accumulate(&mut accumulator, &node, Some("m"), Some(event));
        accumulate(&mut accumulator, &node, Some("m"), Some(event));
        let turn = accumulated_usage(&accumulator);
        assert_eq!(
            turn.usage.and_then(|usage| usage.counters.total_count),
            Some(12),
            "{event:?}"
        );
    }
    let mut unattributed = usage_accumulator();
    let node = io(10, 2);
    accumulate(&mut unattributed, &node, Some("m"), None);
    accumulate(&mut unattributed, &node, Some("m"), None);
    assert_eq!(
        accumulated_usage(&unattributed)
            .usage
            .and_then(|usage| usage.counters.total_count),
        Some(12)
    );
}

#[test]
fn edge_identity_event_cases() {
    let node = io(10, 2);
    assert_eq!(
        usage_identity(&node, Some(""), None),
        usage_identity(&node, None, None)
    );
    assert_eq!(usage_identity(&node, Some("  "), None), "  ");
    assert_eq!(usage_identity(&node, Some("0"), None), "0");
    assert_eq!(usage_identity(&node, Some("-1"), None), "-1");
    assert_eq!(usage_identity(&node, Some("a\nb"), None), "a\nb");
    assert_eq!(usage_identity(&node, Some("コード"), None), "コード");
    assert_eq!(
        usage_identity(&node, Some("e1"), None),
        usage_identity(&node, Some("e1"), None)
    );
    let canonical = usage_identity(&node, None, None);
    assert!(canonical.ends_with('|'));
    assert_eq!(canonical, usage_identity(&node, None, None));
}

#[test]
fn edge_identity_hint_cases() {
    let node = io(10, 2);
    let plain = usage_identity(&node, None, None);
    assert_eq!(usage_identity(&node, None, Some("")), plain);
    assert_eq!(usage_identity(&node, None, Some("  ")), plain);
    assert_ne!(usage_identity(&node, None, Some("0")), plain);
    assert_ne!(usage_identity(&node, None, Some("-1")), plain);
    assert_eq!(usage_identity(&node, None, Some("bad\ntext")), plain);
    assert_eq!(usage_identity(&node, None, Some("モデル")), plain);
    for (hint, kept) in [
        ("a".repeat(127), true),
        ("a".repeat(128), true),
        ("a".repeat(129), false),
    ] {
        let named = usage_identity(&node, None, Some(hint.as_str()));
        assert_eq!(named.ends_with(hint.as_str()), kept);
    }
}

#[test]
fn edge_mark_incomplete_cases() {
    let mut empty = usage_accumulator();
    mark_incomplete(&mut empty);
    let turn = accumulated_usage(&empty);
    assert!(turn.usage.is_none());
    assert!(turn.usage_by_model.is_empty());
    let mut twice = usage_accumulator();
    accumulate(&mut twice, &io(10, 2), Some("model-a"), Some("e1"));
    mark_incomplete(&mut twice);
    mark_incomplete(&mut twice);
    let turn = accumulated_usage(&twice);
    let usage = turn.usage.expect("usage");
    assert_eq!(
        (usage.counters.total_count, usage.total_unknown),
        (None, true)
    );
    assert_eq!(turn.usage_by_model.len(), 1);
    assert_eq!(
        (
            turn.usage_by_model[0].counters.input_count,
            turn.usage_by_model[0].counters.output_count
        ),
        (Some(10), Some(2))
    );
}

#[test]
fn edge_named_models_cases() {
    assert!(named_models(&[]).is_empty());
    assert!(named_models(&[model_row(Some(""))]).is_empty());
    assert!(named_models(&[model_row(Some("  "))]).is_empty());
    assert_eq!(named_models(&[model_row(Some("0"))]), ["0"]);
    assert!(named_models(&[model_row(None)]).is_empty());
    assert_eq!(
        named_models(&[model_row(Some("unknown-model-9"))]),
        ["unknown-model-9"]
    );
    assert_eq!(named_models(&[model_row(Some("-1"))]), ["-1"]);
    assert!(named_models(&[model_row(Some("bad\ntext"))]).is_empty());
    assert!(named_models(&[model_row(Some("モデル"))]).is_empty());
    assert_eq!(named_models(&[model_row(Some("a"))]), ["a"]);
}

#[test]
fn edge_named_models_max_len() {
    for (length, kept) in [(127, true), (128, true), (129, false)] {
        let name = "a".repeat(length);
        assert_eq!(
            named_models(&[model_row(Some(name.as_str()))]).is_empty(),
            !kept
        );
    }
}

#[test]
fn edge_aggregate_interval_inputs() {
    for identity in ["", " ", "0", "unknown", "コード"] {
        let mut value = window_at(Some(cursor_in(identity, 0)), cursor_in(identity, 0));
        value.reasons.push("extra".to_string());
        let summary = aggregate_tokens(&value, &[c1()]);
        assert_eq!(
            summary
                .lower_cursor
                .as_ref()
                .map(|c| c.source_identity.as_str()),
            Some(identity)
        );
        assert_eq!(summary.upper_cursor.as_ref().map(|c| c.sequence), Some(0));
        assert_eq!(summary.groups[0].total, Some(12));
    }
    let mut value = interval(0, 1);
    let summary = aggregate_tokens(&value, &[c1()]);
    assert_eq!(summary.lower_cursor.as_ref().map(|c| c.sequence), Some(0));
    assert_eq!(summary.upper_cursor.as_ref().map(|c| c.sequence), Some(1));
    assert!(matches!(summary.coverage, TokenIntervalCoverage::Complete));
    value.previous_cursor = None;
    value.high_water_cursor = None;
    value.coverage = TokenIntervalCoverage::Unknown;
    let summary = aggregate_tokens(&value, &[c1()]);
    assert!(summary.lower_cursor.is_none());
    assert!(summary.upper_cursor.is_none());
    assert!(matches!(summary.coverage, TokenIntervalCoverage::Unknown));
    assert_eq!(summary.groups[0].total, Some(12));
}

#[test]
fn edge_identity_node_inputs() {
    for value in ["", " ", "-1", "コード"] {
        assert_eq!(
            usage_identity(&s(value), None, None),
            format!("\"{value}\"|")
        );
    }
    assert_eq!(usage_identity(&obj(&[]), None, None), "{}|");
    assert_eq!(usage_identity(&n(0), None, None), "0|");
    assert_eq!(usage_identity(&JsonValue::Null, None, None), "null|");
    assert_eq!(usage_identity(&JsonValue::Bool(true), None, None), "true|");
    assert_eq!(
        usage_identity(&JsonValue::Number(JsonNumber::Signed(-1)), None, None),
        "-1|"
    );
    let repeated = JsonValue::Array(vec![n(1), n(1)]);
    assert_eq!(usage_identity(&repeated, None, None), "[1,1]|");
    let extra = obj(&[("extra", n(1))]);
    assert_eq!(usage_identity(&extra, None, None), "{\"extra\":1}|");
    assert_eq!(
        usage_identity(&with_response_id("unknown"), None, None),
        "unknown"
    );
    assert_eq!(
        usage_identity(&extra, None, None),
        usage_identity(&extra, None, None)
    );
    for depth in [63, 64, 65] {
        let mut node = JsonValue::Null;
        for _ in 0..depth {
            node = JsonValue::Array(vec![node]);
        }
        let identity = usage_identity(&node, None, None);
        if depth <= 64 {
            assert_eq!(
                identity,
                format!("{}null{}|", "[".repeat(depth), "]".repeat(depth))
            );
        } else {
            assert_eq!(identity, "not known|");
        }
    }
}

#[test]
fn edge_accumulator_access() {
    let mut accumulator = usage_accumulator();
    assert!(accumulated_usage(&accumulator).usage.is_none());
    accumulate(&mut accumulator, &io(10, 2), None, None);
    let first = accumulated_usage(&accumulator);
    let second = accumulated_usage(&accumulator);
    assert_eq!(
        first.usage.as_ref().and_then(|v| v.counters.total_count),
        Some(12)
    );
    assert_eq!(first, second);
}
