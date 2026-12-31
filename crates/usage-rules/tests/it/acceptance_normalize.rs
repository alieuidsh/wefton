pub use crate::normalize_fixture as fixture;

use fixture::*;
use wefton_contracts::usage_records::{
    TokenContribution, TokenCoverageReason, TokenCursor, TokenIntervalCoverage, TokenSnapshot,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_usage_rules::aggregate::CounterField;
use wefton_usage_rules::token_interval::{
    TokenGroup, aggregate_tokens, interval_completeness, interval_contributions, interval_totals,
    select_interval,
};
use wefton_usage_rules::usage_normalize::{
    CounterSchema, accumulate, accumulated_usage, counter_aliases, known_model_name,
    mark_incomplete, named_models, normalize_counters, normalize_usage_node, usage_accumulator,
    usage_identity,
};

fn group<'a>(groups: &'a [TokenGroup], runtime: &str) -> &'a TokenGroup {
    groups
        .iter()
        .find(|group| group.runtime == runtime)
        .expect("group")
}

#[test]
fn fx2_token_interval_first_interval() {
    let interval = select_interval(&snapshot(vec![c1()], Some(0), Some(1)), None);
    assert_eq!(sequences(&interval), (Some(0), Some(1)));
    assert!(matches!(
        interval.coverage,
        TokenIntervalCoverage::Unavailable
    ));
}

#[test]
fn fx2_token_interval_empty_next() {
    let interval = select_interval(&snapshot(vec![c1()], Some(0), Some(1)), Some(&cursor(1)));
    assert_eq!(sequences(&interval), (Some(1), Some(1)));
}

#[test]
fn fx2_token_interval_next_after_append() {
    let interval = select_interval(
        &snapshot(vec![c1(), c2()], Some(0), Some(2)),
        Some(&cursor(1)),
    );
    assert_eq!(sequences(&interval), (Some(1), Some(2)));
}

#[test]
fn fx2_token_interval_missing_cursor_unknown() {
    let interval = select_interval(&snapshot(vec![c1()], Some(0), None), Some(&cursor(1)));
    assert!(matches!(interval.coverage, TokenIntervalCoverage::Unknown));
    assert!(!interval.reasons.is_empty());
}

#[test]
fn missing_source_identity_unknown() {
    let empty = |seq: u64| TokenCursor {
        source_identity: String::new(),
        sequence: seq,
    };
    let snap = TokenSnapshot {
        project_id: "proj-s16b".to_string(),
        contributions: vec![c1()],
        earliest_retained_cursor: Some(empty(0)),
        current_cursor: Some(empty(1)),
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: at(9_000),
    };
    let interval = select_interval(&snap, Some(&empty(0)));
    assert!(matches!(interval.coverage, TokenIntervalCoverage::Unknown));
    assert!(!interval.reasons.is_empty());
}

#[test]
fn fx2_token_interval_retention_gap_unknown() {
    let interval = select_interval(&snapshot(vec![c3()], Some(2), Some(3)), Some(&cursor(1)));
    assert!(matches!(interval.coverage, TokenIntervalCoverage::Unknown));
    assert!(!interval.reasons.is_empty());
}

#[test]
fn fx2_token_interval_boundary_in_d1_only() {
    let snapshot = snapshot(vec![c1()], Some(0), Some(1));
    assert_eq!(
        ids(&interval_contributions(&snapshot, &interval(0, 1))),
        ["c1"]
    );
    assert!(interval_contributions(&snapshot, &interval(1, 1)).is_empty());
}

#[test]
fn fx2_token_interval_late_record_next() {
    let snapshot = snapshot(vec![c1(), c2()], Some(0), Some(2));
    assert!(c2().event_at < c1().event_at);
    assert_eq!(
        ids(&interval_contributions(&snapshot, &interval(0, 1))),
        ["c1"]
    );
    assert_eq!(
        ids(&interval_contributions(&snapshot, &interval(1, 2))),
        ["c2"]
    );
}

#[test]
fn fx2_token_interval_replay_not_added() {
    let snapshot = snapshot(vec![c1(), c2(), c2()], Some(0), Some(2));
    assert_eq!(
        ids(&interval_contributions(&snapshot, &interval(1, 2))),
        ["c2"]
    );
}

#[test]
fn fx2_token_interval_d1_group() {
    let summary = aggregate_tokens(&interval(0, 1), &[c1()]);
    assert_eq!(summary.groups.len(), 1);
    let r = &summary.groups[0];
    assert_eq!(
        (r.runtime.as_str(), r.agent.as_deref(), r.turns),
        ("R", Some("a"), 1)
    );
    assert_eq!((r.input, r.output, r.total), (Some(10), Some(2), Some(12)));
    assert_eq!((r.known_subtotal, r.unknown_turns), (12, 0));
    assert_eq!(r.models, ["family/model-a"]);
    assert!(r.coverage.is_empty());
}

#[test]
fn fx2_token_interval_total_only_group() {
    let summary = aggregate_tokens(&interval(1, 2), &[c2()]);
    assert_eq!(summary.groups.len(), 1);
    let s = &summary.groups[0];
    assert_eq!(
        (s.runtime.as_str(), s.turns, s.total, s.input, s.output),
        ("S", 1, Some(9), None, None)
    );
}

#[test]
fn fx2_token_interval_incomplete_total() {
    let summary = aggregate_tokens(&interval(2, 3), &[c3()]);
    assert_eq!(summary.groups.len(), 1);
    let r = &summary.groups[0];
    assert_eq!(
        (r.total, r.input, r.output, r.unknown_turns),
        (None, Some(3), Some(2), 1)
    );
}

#[test]
fn fx2_token_interval_overall_r_unknown_total() {
    let summary = aggregate_tokens(&interval(0, 3), &[c1(), c2(), c3()]);
    let r = group(&summary.groups, "R");
    assert_eq!((r.total, r.known_subtotal, r.unknown_turns), (None, 12, 1));
    let s = group(&summary.groups, "S");
    assert_eq!((s.total, s.input, s.output), (Some(9), None, None));
}

#[test]
fn fx2_token_interval_group_by_recorded_runtime() {
    let summary = aggregate_tokens(&interval(0, 2), &[c1(), c2()]);
    let order: Vec<(&str, Option<&str>)> = summary
        .groups
        .iter()
        .map(|group| (group.runtime.as_str(), group.agent.as_deref()))
        .collect();
    assert_eq!(order, [("R", Some("a")), ("S", Some("a"))]);
}

#[test]
fn fx2_token_interval_missing_counters_not_zero() {
    let summary = aggregate_tokens(
        &interval(0, 4),
        &[contribution("c4", 4, "R", counters(None, None, None))],
    );
    let r = &summary.groups[0];
    assert_eq!((r.input, r.output, r.total, r.turns), (None, None, None, 1));
    assert!(matches!(
        r.coverage.as_slice(),
        [TokenCoverageReason::CounterUnknown]
    ));
}

#[test]
fn fx2_token_interval_coverage_reasons_distinct() {
    let reasons = [
        TokenCoverageReason::AccountingDisabled,
        TokenCoverageReason::VersionUnpinned,
        TokenCoverageReason::CounterUnknown,
    ];
    let members: Vec<TokenContribution> = reasons
        .into_iter()
        .enumerate()
        .map(|(index, reason)| {
            let mut member = contribution(
                &format!("k{index}"),
                index as u64 + 1,
                "R",
                counters(Some(10), Some(2), Some(12)),
            );
            member.agent_id = format!("agent-{index}");
            member.completeness.coverage_reasons = vec![reason];
            member
        })
        .collect();
    let summary = aggregate_tokens(&interval(0, 3), &members);
    assert_eq!(summary.groups.len(), 3);
    let disabled = summary
        .groups
        .iter()
        .find(|group| group.agent.as_deref() == Some("agent-0"))
        .expect("group");
    assert!(matches!(
        disabled.coverage.as_slice(),
        [TokenCoverageReason::AccountingDisabled]
    ));
    assert_eq!(disabled.total, Some(12));
    let unpinned = summary
        .groups
        .iter()
        .find(|group| group.agent.as_deref() == Some("agent-1"))
        .expect("group");
    assert!(matches!(
        unpinned.coverage.as_slice(),
        [TokenCoverageReason::VersionUnpinned]
    ));
    let unknown = summary
        .groups
        .iter()
        .find(|group| group.agent.as_deref() == Some("agent-2"))
        .expect("group");
    assert!(matches!(
        unknown.coverage.as_slice(),
        [TokenCoverageReason::CounterUnknown]
    ));
}

#[test]
fn fx2_token_interval_totals_c1() {
    let totals = interval_totals(&[c1()]);
    assert_eq!(
        (totals.input_count, totals.output_count, totals.total_count),
        (Some(10), Some(2), Some(12))
    );
}

#[test]
fn fx2_token_interval_totals_unknown_member() {
    assert_eq!(interval_totals(&[c1(), c2(), c3()]).total_count, None);
}

#[test]
fn fx2_token_interval_completeness_incomplete() {
    assert!(interval_completeness(&[c1(), c3()]).total_unknown);
    assert!(!interval_completeness(&[c1()]).total_unknown);
}

#[test]
fn fx2_token_interval_completeness_total_only() {
    let completeness = interval_completeness(&[c1(), c2()]);
    assert_eq!(
        (completeness.total_unknown, completeness.components_complete),
        (false, false)
    );
}

#[test]
fn u12_counter_aliases_usage_normalize() {
    assert_eq!(
        counter_aliases(CounterField::Input),
        ["input_tokens", "inputTokens", "input", "prompt_tokens"]
    );
    assert_eq!(
        counter_aliases(CounterField::Output),
        [
            "output_tokens",
            "outputTokens",
            "output",
            "completion_tokens"
        ]
    );
    assert_eq!(
        counter_aliases(CounterField::CacheRead),
        [
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
            "cacheReadTokens",
            "cachedReadTokens",
            "cachedInputTokens",
            "cached_input_tokens",
            "cacheRead"
        ]
    );
    assert_eq!(
        counter_aliases(CounterField::CacheWrite),
        [
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_tokens",
            "cacheWriteTokens",
            "cachedWriteTokens",
            "cacheWrite"
        ]
    );
    assert_eq!(
        counter_aliases(CounterField::Total),
        ["total_tokens", "totalTokens"]
    );
}

#[test]
fn w221a_total_from_input_output_usage_normalize() {
    let normalized = normalize_counters(&io(10, 2), None).expect("object");
    assert_eq!(
        tuple(&normalized.counters),
        [Some(10), Some(2), None, None, Some(12)]
    );
    assert!(!normalized.total_unknown);
    let camel = normalize_counters(
        &obj(&[("inputTokens", n(10)), ("outputTokens", n(2))]),
        None,
    )
    .expect("object");
    assert_eq!(camel.counters.total_count, Some(12));
}

#[test]
fn w221d_disjoint_missing_cache_unknown_usage_normalize() {
    let normalized =
        normalize_counters(&io(10, 2), Some(CounterSchema::DisjointComponents)).expect("object");
    assert_eq!(
        tuple(&normalized.counters),
        [Some(10), Some(2), None, None, None]
    );
    assert!(normalized.total_unknown);
}

#[test]
fn w221d_disjoint_four_counters_sum_usage_normalize() {
    let value = obj(&[
        ("input", n(10)),
        ("output", n(2)),
        ("cacheRead", n(1)),
        ("cacheWrite", n(3)),
    ]);
    let normalized =
        normalize_counters(&value, Some(CounterSchema::DisjointComponents)).expect("object");
    assert_eq!(normalized.counters.total_count, Some(16));
}

#[test]
fn w221d_reported_total_wins_usage_normalize() {
    let value = obj(&[
        ("input_tokens", n(10)),
        ("output_tokens", n(2)),
        ("total_tokens", n(42)),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(
        tuple(&normalized.counters),
        [Some(10), Some(2), None, None, Some(42)]
    );
    assert!(!normalized.total_unknown);
}

#[test]
fn u12_reported_total_with_cache_usage_normalize() {
    let value = obj(&[
        ("input_tokens", n(10)),
        ("output_tokens", n(2)),
        ("total_tokens", n(17)),
        ("cache_read_input_tokens", n(5)),
        ("secret", s("private")),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(
        tuple(&normalized.counters),
        [Some(10), Some(2), Some(5), None, Some(17)]
    );
}

#[test]
fn openai_api_usage_details_normalize() {
    let value = obj(&[
        ("prompt_tokens", n(100)),
        ("completion_tokens", n(20)),
        ("prompt_tokens_details", obj(&[("cached_tokens", n(80))])),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.input_count, Some(100));
    assert_eq!(normalized.counters.output_count, Some(20));
    assert_eq!(normalized.counters.cache_read_count, Some(80));
}

#[test]
fn cached_read_tokens_usage_normalize() {
    let value = obj(&[
        ("inputTokens", n(100)),
        ("cachedReadTokens", n(40)),
        ("cachedWriteTokens", n(5)),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.cache_read_count, Some(40));
    assert_eq!(normalized.counters.cache_write_count, Some(5));
}

#[test]
fn cached_input_snake_case_usage_normalize() {
    let value = obj(&[("input_tokens", n(100)), ("cached_input_tokens", n(40))]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.cache_read_count, Some(40));
}

#[test]
fn u12_cached_input_overlap_usage_normalize() {
    let value = obj(&[
        ("inputTokens", n(100)),
        ("outputTokens", n(20)),
        ("cachedInputTokens", n(40)),
        ("totalTokens", n(120)),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(
        tuple(&normalized.counters),
        [Some(100), Some(20), Some(40), None, Some(120)]
    );
}

#[test]
fn u12_cache_without_schema_unknown_usage_normalize() {
    let value = obj(&[
        ("inputTokens", n(10)),
        ("outputTokens", n(2)),
        ("cacheReadTokens", n(5)),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.total_count, None);
    assert!(normalized.total_unknown);
}

#[test]
fn u12_disjoint_with_cache_sum_usage_normalize() {
    let value = obj(&[
        ("inputTokens", n(10)),
        ("outputTokens", n(2)),
        ("cacheReadTokens", n(5)),
        ("cacheWriteTokens", n(3)),
    ]);
    let normalized =
        normalize_counters(&value, Some(CounterSchema::DisjointComponents)).expect("object");
    assert_eq!(normalized.counters.total_count, Some(20));
}

#[test]
fn u12_non_object_none_usage_normalize() {
    assert!(normalize_counters(&JsonValue::Null, None).is_none());
}

#[test]
fn u12_unsafe_counts_unknown_usage_normalize() {
    let normalized = normalize_counters(&io(9_007_199_254_740_992, 2), None).expect("object");
    assert_eq!(normalized.counters.input_count, None);
    assert_eq!(normalized.counters.total_count, None);
}

#[test]
fn negative_cache_read_unknown_usage_normalize() {
    let value = obj(&[
        ("input_tokens", n(10)),
        ("output_tokens", n(2)),
        ("cacheRead", JsonValue::Number(JsonNumber::Signed(-1))),
    ]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.cache_read_count, None);
    assert_eq!(
        (
            normalized.counters.input_count,
            normalized.counters.output_count,
            normalized.counters.total_count,
        ),
        (Some(10), Some(2), Some(12))
    );
    assert!(!normalized.total_unknown);
}

#[test]
fn string_total_unknown_usage_normalize() {
    let value = obj(&[("totalTokens", s("12"))]);
    let normalized = normalize_counters(&value, None).expect("object");
    assert_eq!(normalized.counters.total_count, None);
}

#[test]
fn w221a_model_name_slash_kept_usage_normalize() {
    assert_eq!(
        known_model_name("family/model-a").as_deref(),
        Some("family/model-a")
    );
}

#[test]
fn s13b_f1_model_name_path_shaped_usage_normalize() {
    assert_eq!(known_model_name("../../x").as_deref(), Some("../../x"));
    assert_eq!(known_model_name("C:/x").as_deref(), Some("C:/x"));
}

#[test]
fn s13b_f1_model_name_backslash_none_usage_normalize() {
    assert_eq!(known_model_name("C:\\x"), None);
    assert_eq!(known_model_name("\\\\host\\share"), None);
}

#[test]
fn u12_model_name_whitespace_none_usage_normalize() {
    assert_eq!(known_model_name("bad model\ntext"), None);
}

#[test]
fn w221a_model_name_length_bounds_usage_normalize() {
    let id = "a.b:c/d-".repeat(16);
    assert_eq!(id.len(), 128);
    assert_eq!(known_model_name(&id).as_deref(), Some(id.as_str()));
    assert_eq!(known_model_name(&format!("{id}x")), None);
    assert_eq!(known_model_name(""), None);
}

#[test]
fn w221b_node_total_unknown_keeps_row_usage_normalize() {
    let node = normalize_usage_node(&total_unknown_node(&[("model-a", 10, 2)]), None);
    assert_eq!(node.rows.len(), 1);
    let row = &node.rows[0];
    assert_eq!(row.model.as_deref(), Some("model-a"));
    assert_eq!(
        (
            row.counters.input_count,
            row.counters.output_count,
            row.total_unknown
        ),
        (Some(10), Some(2), true)
    );
    assert!(!node.unknown.is_empty());
}

#[test]
fn w221b_accumulated_total_unknown_usage_normalize() {
    let mut accumulator = usage_accumulator();
    accumulate(
        &mut accumulator,
        &total_unknown_node(&[("model-a", 10, 2)]),
        None,
        None,
    );
    let turn = accumulated_usage(&accumulator);
    let usage = turn.usage.expect("usage");
    assert_eq!(
        (usage.counters.total_count, usage.total_unknown),
        (None, true)
    );
    assert_eq!(turn.usage_by_model.len(), 1);
    let row = &turn.usage_by_model[0];
    assert_eq!(
        (
            row.model.as_deref(),
            row.counters.input_count,
            row.counters.output_count
        ),
        (Some("model-a"), Some(10), Some(2))
    );
}

#[test]
fn s13b_f2_two_models_total_unknown_usage_normalize() {
    let value = total_unknown_node(&[("m1", 10, 2), ("m2", 3, 1)]);
    let node = normalize_usage_node(&value, None);
    let rows: Vec<(Option<&str>, Option<u64>, Option<u64>)> = node
        .rows
        .iter()
        .map(|row| {
            (
                row.model.as_deref(),
                row.counters.input_count,
                row.counters.output_count,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (Some("m1"), Some(10), Some(2)),
            (Some("m2"), Some(3), Some(1))
        ]
    );
    let mut accumulator = usage_accumulator();
    accumulate(&mut accumulator, &value, None, None);
    let usage = accumulated_usage(&accumulator).usage.expect("usage");
    assert_eq!(
        (usage.counters.total_count, usage.total_unknown),
        (None, true)
    );
    let accumulated = accumulated_usage(&accumulator);
    let by_model: Vec<(Option<&str>, Option<u64>, Option<u64>)> = accumulated
        .usage_by_model
        .iter()
        .map(|row| {
            (
                row.model.as_deref(),
                row.counters.input_count,
                row.counters.output_count,
            )
        })
        .collect();
    assert_eq!(
        by_model,
        [
            (Some("m1"), Some(10), Some(2)),
            (Some("m2"), Some(3), Some(1))
        ]
    );
}

#[test]
fn w221a_hint_attributes_model_usage_normalize() {
    let node = normalize_usage_node(&io(10, 2), Some("family/model-a"));
    assert_eq!(node.rows.len(), 1);
    assert_eq!(
        (
            node.rows[0].model.as_deref(),
            node.rows[0].counters.total_count
        ),
        (Some("family/model-a"), Some(12))
    );
    assert!(node.rows.iter().all(|row| row.model.is_some()));
    assert_eq!(named_models(&node.rows), ["family/model-a"]);
}

#[test]
fn w221a_no_hint_unattributed_usage_normalize() {
    let node = normalize_usage_node(&io(10, 2), None);
    assert_eq!(node.rows.len(), 1);
    assert_eq!(node.rows[0].model, None);
}

#[test]
fn w221a_bad_hint_unattributed_usage_normalize() {
    let node = normalize_usage_node(&io(10, 2), Some("bad model\ntext"));
    assert_eq!(node.rows.len(), 1);
    assert_eq!(node.rows[0].model, None);
}

#[test]
fn s13b_f1_path_hint_opaque_usage_normalize() {
    let mut accumulator = usage_accumulator();
    accumulate(&mut accumulator, &io(10, 2), Some("../../x"), None);
    let turn = accumulated_usage(&accumulator);
    assert_eq!(turn.usage_by_model.len(), 1);
    assert_eq!(turn.usage_by_model[0].model.as_deref(), Some("../../x"));
}

#[test]
fn w221c_default_events_total_24_usage_normalize() {
    assert_eq!(
        turn_total(&[
            (with_message_id("r1"), None, None),
            (with_message_id("r2"), None, None)
        ]),
        Some(24)
    );
}

#[test]
fn w221c_mapped_response_id_total_24_usage_normalize() {
    assert_eq!(
        turn_total(&[
            (with_response_id("r1"), None, None),
            (with_response_id("r2"), None, None)
        ]),
        Some(24)
    );
}

#[test]
fn w221c_identical_no_id_deduped_usage_normalize() {
    assert_eq!(
        turn_total(&[
            (io(10, 2), Some("model-a"), None),
            (io(10, 2), Some("model-a"), None)
        ]),
        Some(12)
    );
}

#[test]
fn w221c_first_occurrence_wins_usage_normalize() {
    let late = obj(&[("total_tokens", n(99))]);
    assert_eq!(
        turn_total(&[(io(10, 2), None, Some("e1")), (late, None, Some("e1"))]),
        Some(12)
    );
}

#[test]
fn w221c_identity_reported_id_usage_normalize() {
    assert_eq!(
        usage_identity(&io(10, 2), Some("evt-1"), None),
        usage_identity(&io(5, 5), Some("evt-1"), None)
    );
    assert_ne!(
        usage_identity(&io(10, 2), Some("evt-1"), None),
        usage_identity(&io(10, 2), Some("evt-2"), None)
    );
}

#[test]
fn w221c_identity_includes_model_hint_usage_normalize() {
    assert_ne!(
        usage_identity(&io(10, 2), None, Some("a")),
        usage_identity(&io(10, 2), None, Some("b"))
    );
    assert_eq!(
        usage_identity(&io(10, 2), None, Some("a")),
        usage_identity(&io(10, 2), None, Some("a"))
    );
}

#[test]
fn s13b_mark_incomplete_usage_normalize() {
    let mut accumulator = usage_accumulator();
    accumulate(&mut accumulator, &io(10, 2), Some("model-a"), Some("e1"));
    mark_incomplete(&mut accumulator);
    let turn = accumulated_usage(&accumulator);
    let usage = turn.usage.expect("usage");
    assert_eq!(
        (usage.counters.total_count, usage.total_unknown),
        (None, true)
    );
    let row = &turn.usage_by_model[0];
    assert_eq!(
        (row.counters.input_count, row.counters.output_count),
        (Some(10), Some(2))
    );
}

#[test]
fn s13b_named_models_distinct_usage_normalize() {
    let rows = [
        model_row(Some("a")),
        model_row(Some("a")),
        model_row(None),
        model_row(Some("family/model-a")),
    ];
    let mut names = named_models(&rows);
    names.sort();
    assert_eq!(names, ["a", "family/model-a"]);
}
