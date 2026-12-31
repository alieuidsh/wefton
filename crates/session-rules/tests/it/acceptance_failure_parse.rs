use wefton_foundation::core_error::ErrorCode;
use wefton_session_rules::runtime_failure::{
    BackoffSettings, backoff_delay_ms, compile_failure_patterns, default_backoff,
    failure_pattern_problems, failure_reported_by, format_duration, max_failure_pattern_length,
    max_failure_patterns,
};

fn pats(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn settings(base_ms: u64, max_ms: u64) -> BackoffSettings {
    BackoffSettings {
        base_ms,
        max_ms,
        max_attempts: 3,
    }
}

#[test]
fn f28_default_backoff_values() {
    let b = default_backoff();
    assert_eq!((b.base_ms, b.max_ms, b.max_attempts), (2000, 60000, 3));
}

#[test]
fn f28_backoff_first_retry_default_range() {
    let b = default_backoff();
    assert_eq!(backoff_delay_ms(1, &b, None, 0.0), 1000);
    assert_eq!(backoff_delay_ms(1, &b, None, 1.0), 2000);
}

#[test]
fn f28_backoff_equal_jitter_bounds() {
    let s = settings(1000, 60000);
    assert_eq!(backoff_delay_ms(1, &s, None, 0.0), 500);
    assert_eq!(backoff_delay_ms(1, &s, None, 1.0), 1000);
}

#[test]
fn f28_backoff_doubles_per_attempt() {
    let s = settings(1000, 60000);
    assert_eq!(backoff_delay_ms(2, &s, None, 1.0), 2000);
    assert_eq!(backoff_delay_ms(3, &s, None, 1.0), 4000);
}

#[test]
fn f28_backoff_middle_jitter_rounds() {
    assert_eq!(backoff_delay_ms(2, &settings(2000, 60000), None, 0.5), 3000);
}

#[test]
fn f28_backoff_capped_at_max() {
    assert_eq!(backoff_delay_ms(20, &settings(1000, 5000), None, 1.0), 5000);
}

#[test]
fn f28_backoff_huge_attempt_no_overflow() {
    assert_eq!(backoff_delay_ms(100, &default_backoff(), None, 1.0), 60000);
}

#[test]
fn f28_retry_after_honoured_below_max() {
    assert_eq!(
        backoff_delay_ms(1, &settings(1000, 60000), Some(9000), 0.0),
        9000
    );
}

#[test]
fn f28_retry_after_capped_at_max() {
    assert_eq!(
        backoff_delay_ms(1, &settings(1000, 5000), Some(9000), 0.0),
        5000
    );
}

#[test]
fn f28_format_duration_all_units() {
    assert_eq!(format_duration(93_784_000), "1d 2h 3m 4s");
}

#[test]
fn f28_format_duration_skips_zero_units() {
    assert_eq!(format_duration(7_230_000), "2h 30s");
}

#[test]
fn f28_format_duration_zero() {
    assert_eq!(format_duration(0), "0s");
}

#[test]
fn f28_format_duration_rounds_up() {
    assert_eq!(format_duration(1), "1s");
    assert_eq!(format_duration(1001), "2s");
}

#[test]
fn f28_patterns_valid_list_has_no_problems() {
    assert!(failure_pattern_problems(&pats(&["boom"])).is_empty());
}

#[test]
fn f28_patterns_empty_list_ok() {
    assert!(failure_pattern_problems(&[]).is_empty());
}

#[test]
fn f28_patterns_unclosed_group() {
    let p = failure_pattern_problems(&pats(&["(unclosed"]));
    assert_eq!(p.len(), 1);
    assert!(p[0].contains("[0]"));
}

#[test]
fn f28_patterns_over_200_chars() {
    let p = failure_pattern_problems(&[String::from("x").repeat(300)]);
    assert_eq!(p.len(), 1);
    assert!(p[0].contains("[0]") && p[0].contains("200"));
}

#[test]
fn f28_patterns_200_chars_ok() {
    assert!(failure_pattern_problems(&[String::from("x").repeat(200)]).is_empty());
}

#[test]
fn f28_patterns_201_chars_rejected() {
    let p = failure_pattern_problems(&[String::from("x").repeat(201)]);
    assert_eq!(p.len(), 1);
    assert!(p[0].contains("[0]"));
}

#[test]
fn f28_patterns_17_entries_rejected() {
    let items: Vec<String> = (0..17).map(|i| format!("e{i}")).collect();
    let p = failure_pattern_problems(&items);
    assert_eq!(p.len(), 1);
    assert!(p[0].contains("16"));
}

#[test]
fn f28_patterns_16_entries_ok() {
    let items: Vec<String> = (0..16).map(|i| format!("e{i}")).collect();
    assert!(failure_pattern_problems(&items).is_empty());
}

#[test]
fn f28_patterns_one_problem_per_bad_pattern() {
    let p = failure_pattern_problems(&[
        String::from("ok"),
        String::from("(bad"),
        String::from("x").repeat(201),
    ]);
    assert_eq!(p.len(), 2);
    assert!(p[0].contains("[1]"));
    assert!(p[1].contains("[2]"));
}

#[test]
fn f28_max_failure_patterns_is_16() {
    assert_eq!(max_failure_patterns(), 16);
}

#[test]
fn f28_max_failure_pattern_length_is_200() {
    assert_eq!(max_failure_pattern_length(), 200);
}

#[test]
fn f28_compile_valid_patterns() {
    assert_eq!(
        compile_failure_patterns(&pats(&["BOOM", "^E[0-9]+$"]))
            .map(|v| v.len())
            .ok(),
        Some(2)
    );
}

#[test]
fn f28_compile_invalid_pattern_errs() {
    let Err(err) = compile_failure_patterns(&pats(&["ok", "(unclosed"])) else {
        panic!("an invalid pattern must be refused");
    };
    assert!(matches!(err.code, ErrorCode::InvalidInput));
}

#[test]
fn f28_reported_by_matches_anywhere() {
    assert_eq!(
        failure_reported_by("line one\nRATE\nline three", &pats(&["RATE"])).ok(),
        Some(true)
    );
}

#[test]
fn f28_reported_by_empty_list_false() {
    assert_eq!(failure_reported_by("anything", &[]).ok(), Some(false));
}

#[test]
fn f28_reported_by_no_match_false() {
    assert_eq!(
        failure_reported_by("all good", &pats(&["BOOM"])).ok(),
        Some(false)
    );
}

#[test]
fn f28_reported_by_reply_with_pattern_true() {
    assert_eq!(
        failure_reported_by("BOOM: the runtime reported an error", &pats(&["BOOM"])).ok(),
        Some(true)
    );
}

#[test]
fn f28_reported_by_invalid_pattern_errs() {
    let Err(err) = failure_reported_by("x", &pats(&["(unclosed"])) else {
        panic!("an invalid pattern must be refused");
    };
    assert!(matches!(err.code, ErrorCode::InvalidInput));
}

#[test]
fn edge_backoff_attempt_zero_half_step() {
    let s = settings(1000, 60000);
    assert_eq!(backoff_delay_ms(0, &s, None, 0.0), 250);
    assert_eq!(backoff_delay_ms(0, &s, None, 1.0), 500);
}

#[test]
fn edge_backoff_zero_base_is_zero() {
    assert_eq!(backoff_delay_ms(1, &settings(0, 60000), None, 1.0), 0);
}

#[test]
fn edge_backoff_zero_max_is_zero() {
    assert_eq!(backoff_delay_ms(1, &settings(1000, 0), None, 1.0), 0);
}

#[test]
fn edge_backoff_retry_after_zero() {
    assert_eq!(backoff_delay_ms(1, &settings(1000, 60000), Some(0), 1.0), 0);
}

#[test]
fn edge_backoff_random_zero_half_step() {
    assert_eq!(backoff_delay_ms(1, &settings(1000, 60000), None, 0.0), 500);
}

#[test]
fn edge_backoff_random_negative() {
    assert_eq!(backoff_delay_ms(1, &settings(1000, 60000), None, -1.0), 0);
}

#[test]
fn edge_patterns_empty_text_ok() {
    assert!(failure_pattern_problems(&pats(&[""])).is_empty());
}

#[test]
fn edge_patterns_blank_ok() {
    assert!(failure_pattern_problems(&pats(&[" "])).is_empty());
}

#[test]
fn edge_patterns_zero_list_ok() {
    assert!(failure_pattern_problems(&[]).is_empty());
}

#[test]
fn edge_patterns_15_entries_ok() {
    let items: Vec<String> = (0..15).map(|i| format!("e{i}")).collect();
    assert!(failure_pattern_problems(&items).is_empty());
}

#[test]
fn edge_patterns_199_chars_ok() {
    assert!(failure_pattern_problems(&[String::from("x").repeat(199)]).is_empty());
}

#[test]
fn edge_patterns_non_ascii_ok() {
    assert!(failure_pattern_problems(&pats(&["\u{e9}"])).is_empty());
}

#[test]
fn edge_patterns_repeated_ok() {
    assert!(failure_pattern_problems(&pats(&["boom", "boom"])).is_empty());
}

#[test]
fn edge_compile_empty_text_ok() {
    assert_eq!(
        compile_failure_patterns(&pats(&[""])).map(|v| v.len()).ok(),
        Some(1)
    );
}

#[test]
fn edge_compile_empty_list_ok() {
    assert_eq!(compile_failure_patterns(&[]).map(|v| v.len()).ok(), Some(0));
}

#[test]
fn edge_compile_blank_ok() {
    assert_eq!(
        compile_failure_patterns(&pats(&[" "]))
            .map(|v| v.len())
            .ok(),
        Some(1)
    );
}

#[test]
fn edge_compile_non_ascii_ok() {
    assert_eq!(
        compile_failure_patterns(&pats(&["\u{e9}"]))
            .map(|v| v.len())
            .ok(),
        Some(1)
    );
}

#[test]
fn edge_compile_repeated_ok() {
    assert_eq!(
        compile_failure_patterns(&pats(&["BOOM", "BOOM"]))
            .map(|v| v.len())
            .ok(),
        Some(2)
    );
}

#[test]
fn edge_compile_control_valid_second() {
    assert_eq!(
        compile_failure_patterns(&pats(&["ok", "unclosed"]))
            .map(|v| v.len())
            .ok(),
        Some(2)
    );
}

#[test]
fn edge_reported_output_blank_zero_false() {
    assert_eq!(failure_reported_by("", &pats(&["RATE"])).ok(), Some(false));
    assert_eq!(
        failure_reported_by("   ", &pats(&["RATE"])).ok(),
        Some(false)
    );
    assert_eq!(failure_reported_by("0", &pats(&["RATE"])).ok(), Some(false));
}

#[test]
fn edge_reported_output_non_ascii_true() {
    assert_eq!(
        failure_reported_by("\u{fc}nic\u{f6}de RATE", &pats(&["RATE"])).ok(),
        Some(true)
    );
}

#[test]
fn edge_reported_output_repeated_true() {
    assert_eq!(
        failure_reported_by("RATE RATE", &pats(&["RATE"])).ok(),
        Some(true)
    );
}

#[test]
fn edge_reported_pattern_empty_matches() {
    assert_eq!(failure_reported_by("x", &pats(&[""])).ok(), Some(true));
}

#[test]
fn edge_reported_pattern_blank_literal() {
    assert_eq!(failure_reported_by("a b", &pats(&[" "])).ok(), Some(true));
}

#[test]
fn edge_reported_pattern_zero_list_false() {
    assert_eq!(failure_reported_by("RATE", &[]).ok(), Some(false));
}

#[test]
fn edge_reported_pattern_non_ascii_true() {
    assert_eq!(
        failure_reported_by("\u{fc}", &pats(&["\u{fc}"])).ok(),
        Some(true)
    );
}

#[test]
fn edge_reported_pattern_repeated_true() {
    assert_eq!(
        failure_reported_by("RATE", &pats(&["RATE", "RATE"])).ok(),
        Some(true)
    );
}

#[test]
fn edge_reported_control_unclosed_free() {
    assert_eq!(
        failure_reported_by("x", &pats(&["unclosed"])).ok(),
        Some(false)
    );
}
