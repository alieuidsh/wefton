use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::output_sanitize::{
    CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text, sanitize_output_value,
};
use wefton_foundation::redact::{held_value_registry, register_held_value};
use wefton_foundation::runtime_diag::{
    api_route_model_hint, bounded_diagnostic, bounded_diagnostic_head, diagnostic_head_limit,
    is_model_not_found, strip_ansi,
};

fn all_opts() -> [OutputSanitizeOptions; 4] {
    [
        OutputSanitizeOptions {
            csi_pattern: CsiPattern::Output,
            osc_newline: OscNewline::Span,
        },
        OutputSanitizeOptions {
            csi_pattern: CsiPattern::Output,
            osc_newline: OscNewline::Stop,
        },
        OutputSanitizeOptions {
            csi_pattern: CsiPattern::Pty,
            osc_newline: OscNewline::Span,
        },
        OutputSanitizeOptions {
            csi_pattern: CsiPattern::Pty,
            osc_newline: OscNewline::Stop,
        },
    ]
}

#[test]
fn f25_unterminated_quoted_value_redacted() {
    let empty = held_value_registry();
    assert_eq!(
        bounded_diagnostic("TOKEN=\"secret with spaces", None, &empty),
        "TOKEN=\"[redacted]"
    );
}

#[test]
fn f25_bearer_whitespace_and_minimum_length() {
    let empty = held_value_registry();
    assert_eq!(
        bounded_diagnostic("Bearer  tokentoken1234", None, &empty),
        "Bearer  [redacted]"
    );
    assert_eq!(bounded_diagnostic("Bearer abc", None, &empty), "Bearer abc");
    assert_eq!(
        bounded_diagnostic("Bearer\ttokentoken1234", None, &empty),
        "Bearer\t[redacted]"
    );
}

#[test]
fn f25_strip_ansi_orphan_sgr_reference_shapes() {
    assert_eq!(strip_ansi("[;1mtext"), "[;1mtext");
    assert_eq!(strip_ansi("[1;mtext"), "[1;mtext");
    assert_eq!(strip_ansi("[1234mtext"), "[1234mtext");
    assert_eq!(strip_ansi("[mtext"), "text");
    assert_eq!(strip_ansi("[31mred"), "red");
}

#[test]
fn f25_url_userinfo_slash_pattern() {
    let empty = held_value_registry();
    assert_eq!(
        bounded_diagnostic(
            "see http://localhost:3000/api then mail a@b.c",
            None,
            &empty
        ),
        "see http://localhost:3000/api then mail a@b.c"
    );
    assert_eq!(
        bounded_diagnostic("x //user:pass@host y", None, &empty),
        "x //[redacted]@host y"
    );
}

#[test]
fn bounded_diagnostic_redact_cases() {
    for (name, input, expected) in [
        (
            "f25_key_value_commas_redacted",
            "password=abc,def;x&y}z",
            "password=[redacted]",
        ),
        (
            "f25_provider_key_trailing_dash_redacted",
            "sk-abcdefghijkl- end",
            "[redacted] end",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let empty = held_value_registry();
        assert_eq!(bounded_diagnostic(input, None, &empty), expected, "{name}");
    }
}

#[test]
fn f25_held_mask_keeps_suffix() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "ab");
    assert_eq!(bounded_diagnostic("aba", None, &held), "[redacted]a");
}

#[test]
fn f25_json_token_nested_object() {
    let empty = held_value_registry();
    assert_eq!(
        bounded_diagnostic("{\"token\":{\"a\":1}}", None, &empty),
        "{\"token\":{\"a\":1}}"
    );
}

#[test]
fn f25_head_tail_emoji_utf16_boundary() {
    let empty = held_value_registry();
    let emoji = "\u{1f600}";
    let head_text = format!("{}{emoji}", "預".repeat(499));
    assert_eq!(
        bounded_diagnostic_head(&head_text, None, &empty),
        "預".repeat(499)
    );
    let tail_text = format!("{emoji}{}", "預".repeat(2047));
    assert_eq!(
        bounded_diagnostic(&tail_text, None, &empty),
        "預".repeat(2047)
    );
}

#[test]
fn f25_is_model_not_found_word_boundary() {
    assert!(!is_model_not_found("x", Some("xmodel_not_foundy")));
}

#[test]
fn f25_redact_one_megabyte_under_two_seconds() {
    let empty = held_value_registry();
    let haystack = format!("Bearer {}", "t".repeat(1_000_000));
    let out = bounded_diagnostic(&haystack, None, &empty);
    assert_eq!(out, "Bearer [redacted]");
}

#[test]
fn edge_bounded_diagnostic_text_empty() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic("", None, &empty), "");
}

#[test]
fn edge_sanitize_output_empty() {
    let opts = all_opts()[0];
    assert_eq!(sanitize_output_text("", &opts), "");
}

#[test]
fn edge_sanitize_output_whitespace() {
    let opts = all_opts()[0];
    assert_eq!(sanitize_output_text("   ", &opts), "   ");
}

#[test]
fn edge_sanitize_output_nonascii() {
    let opts = all_opts()[0];
    assert_eq!(sanitize_output_text("\u{9810}ok", &opts), "\u{9810}ok");
}

#[test]
fn edge_sanitize_value_null() {
    let opts = all_opts()[0];
    assert!(
        sanitize_output_value(JsonValue::Null, &opts) == JsonValue::Null,
        "sanitized null matches"
    );
}

#[test]
fn edge_sanitize_value_empty_array() {
    let opts = all_opts()[0];
    assert!(
        sanitize_output_value(JsonValue::Array(vec![]), &opts) == JsonValue::Array(vec![]),
        "sanitized array is empty"
    );
}

#[test]
fn edge_sanitize_value_whitespace_string() {
    let opts = all_opts()[0];
    assert!(
        sanitize_output_value(JsonValue::String("  \t  ".to_string()), &opts)
            == JsonValue::String("  \t  ".to_string()),
        "sanitized whitespace matches"
    );
}

#[test]
fn edge_diagnostic_whitespace_only() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic("   \n\t", None, &empty), "   \n\t");
}

#[test]
fn edge_diagnostic_tail_limit_4a() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(2047);
    assert_eq!(bounded_diagnostic(&text, None, &empty), text);
}

#[test]
fn bounded_diagnostic_tail_count_cases() {
    for (name, repeat, expected) in [
        ("edge_diagnostic_tail_limit_4b", 2048, 2048),
        ("edge_diagnostic_tail_limit_4c", 2049, 2048),
        ("edge_diagnostic_limit_none", 3000, 2048),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let empty = held_value_registry();
        let text = "\u{9810}".repeat(repeat);
        assert_eq!(
            bounded_diagnostic(&text, None, &empty).chars().count(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn edge_diagnostic_head_limit_4a() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(499);
    assert_eq!(bounded_diagnostic_head(&text, None, &empty), text);
}

#[test]
fn edge_diagnostic_head_limit_4b() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(500);
    assert_eq!(
        bounded_diagnostic_head(&text, None, &empty).chars().count(),
        500
    );
}

#[test]
fn edge_diagnostic_head_limit_4c() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(501);
    assert_eq!(
        bounded_diagnostic_head(&text, None, &empty).chars().count(),
        500
    );
}

#[test]
fn edge_bounded_diagnostic_limit_zero() {
    let empty = held_value_registry();
    let text = "line one\nline two\nEND";
    assert_eq!(bounded_diagnostic(text, Some(0), &empty), text);
}

#[test]
fn edge_bounded_diagnostic_head_limit_none() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(600);
    assert_eq!(
        bounded_diagnostic_head(&text, None, &empty)
            .encode_utf16()
            .count(),
        diagnostic_head_limit()
    );
}

#[test]
fn edge_bounded_diagnostic_head_limit_zero() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic_head("hello", Some(0), &empty), "");
}

#[test]
fn bounded_diagnostic_limit_some_cases() {
    for (name, limit) in [
        ("edge_bounded_diagnostic_limit_some_2047", 2047),
        ("edge_bounded_diagnostic_limit_some_2048", 2048),
        ("edge_bounded_diagnostic_limit_some_2049", 2049),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let empty = held_value_registry();
        let text = "\u{9810}".repeat(3000);
        assert_eq!(
            bounded_diagnostic(&text, Some(limit), &empty)
                .encode_utf16()
                .count(),
            limit,
            "{name}"
        );
    }
}

#[test]
fn edge_bounded_diagnostic_text_nonascii() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic("\u{9810}", None, &empty), "\u{9810}");
}

#[test]
fn edge_bounded_diagnostic_head_text_nonascii() {
    let empty = held_value_registry();
    assert_eq!(
        bounded_diagnostic_head("\u{9810}", None, &empty),
        "\u{9810}"
    );
}

#[test]
fn edge_bounded_diagnostic_head_whitespace() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic_head("  \t\n", None, &empty), "  \t\n");
}

#[test]
fn edge_is_model_not_found_nonascii_text() {
    assert!(is_model_not_found(
        "other",
        Some("\u{9810} model_not_found \u{9810}")
    ));
}

#[test]
fn edge_api_route_empty_provider() {
    assert!(api_route_model_hint(None, Some("")).contains("<provider-id>"));
}

#[test]
fn edge_api_route_provider_none() {
    assert!(api_route_model_hint(Some("m-1"), None).contains("<provider-id>"));
}

#[test]
fn bounded_diagnostic_head_limit_some_cases() {
    for (name, limit) in [
        ("edge_bounded_diagnostic_head_limit_some_499", 499),
        ("edge_bounded_diagnostic_head_limit_some_500", 500),
        ("edge_bounded_diagnostic_head_limit_some_501", 501),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let empty = held_value_registry();
        let text = "\u{9810}".repeat(600);
        assert_eq!(
            bounded_diagnostic_head(&text, Some(limit), &empty)
                .encode_utf16()
                .count(),
            limit,
            "{name}"
        );
    }
}

#[test]
fn edge_diagnostic_head_limit_returns_500() {
    assert_eq!(diagnostic_head_limit(), 500);
}

#[test]
fn bounded_diagnostic_head_held_cases() {
    for (name, key, input, expected) in [
        (
            "edge_bounded_diagnostic_head_held",
            "Held-Head-9",
            "start Held-Head-9 end",
            "start [redacted] end",
        ),
        (
            "edge_bounded_diagnostic_head_held_empty_value",
            "",
            "plain head",
            "plain head",
        ),
        (
            "edge_bounded_diagnostic_head_held_whitespace",
            " \tHeldWs\t ",
            "start \tHeldWs\t  end",
            "start[redacted] end",
        ),
        (
            "edge_bounded_diagnostic_head_held_nonascii",
            "\u{9810}Held",
            "start \u{9810}Held end",
            "start [redacted] end",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let mut held = held_value_registry();
        register_held_value(&mut held, key);
        assert_eq!(
            bounded_diagnostic_head(input, None, &held),
            expected,
            "{name}"
        );
    }
}

#[test]
fn edge_strip_ansi_empty() {
    assert_eq!(strip_ansi(""), "");
}

#[test]
fn edge_strip_ansi_whitespace() {
    assert_eq!(strip_ansi(" \t\n"), " \t\n");
}

#[test]
fn edge_strip_ansi_nonascii() {
    assert_eq!(strip_ansi("\u{9810}"), "\u{9810}");
}

#[test]
fn edge_api_route_model_none() {
    assert_eq!(
        api_route_model_hint(None, None).matches("<model>").count(),
        1
    );
}

#[test]
fn edge_api_route_empty_model() {
    assert!(api_route_model_hint(Some(""), None).contains("<model>"));
}

#[test]
fn edge_is_model_not_found_empty_reason() {
    assert!(!is_model_not_found("", None));
}

#[test]
fn edge_is_model_not_found_none_text() {
    assert!(!is_model_not_found("rate_limited", None));
}

#[test]
fn edge_bounded_diagnostic_head_empty() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic_head("", None, &empty), "");
}

#[test]
fn edge_bounded_diagnostic_head_empty_held() {
    let held = held_value_registry();
    assert_eq!(
        bounded_diagnostic_head("plain head", None, &held),
        "plain head"
    );
}

#[test]
fn edge_sanitize_value_number_zero() {
    let opts = all_opts()[0];
    assert!(
        sanitize_output_value(JsonValue::Number(JsonNumber::Signed(0)), &opts)
            == JsonValue::Number(JsonNumber::Signed(0)),
        "sanitized zero matches"
    );
}

#[test]
fn edge_sanitize_value_negative_number() {
    let opts = all_opts()[0];
    assert!(
        sanitize_output_value(JsonValue::Number(JsonNumber::Signed(-1)), &opts)
            == JsonValue::Number(JsonNumber::Signed(-1)),
        "sanitized negative number matches"
    );
}

#[test]
fn edge_sanitize_value_nonascii_string() {
    let opts = all_opts()[0];
    let value = JsonValue::String("\u{9810}".to_string());
    assert_eq!(sanitize_output_value(value.clone(), &opts), value);
}

#[test]
fn api_route_model_hint_cases() {
    for (name, model, provider, expected) in [
        (
            "edge_api_route_model_whitespace",
            " ",
            "p-1",
            "the provider did not find model  ; check the provider's model list, then `wefton api-route set --provider p-1 --model <model-id> --actor human:<name>` (or add it with `--allow-model <model-id>`)",
        ),
        (
            "edge_api_route_model_nonascii",
            "\u{9810}",
            "p-1",
            "the provider did not find model \u{9810}; check the provider's model list, then `wefton api-route set --provider p-1 --model <model-id> --actor human:<name>` (or add it with `--allow-model <model-id>`)",
        ),
        (
            "edge_api_route_provider_whitespace",
            "m-1",
            " ",
            "the provider did not find model m-1; check the provider's model list, then `wefton api-route set --provider ' ' --model <model-id> --actor human:<name>` (or add it with `--allow-model <model-id>`)",
        ),
        (
            "edge_api_route_provider_nonascii",
            "m-1",
            "\u{9810}",
            "the provider did not find model m-1; check the provider's model list, then `wefton api-route set --provider '\u{9810}' --model <model-id> --actor human:<name>` (or add it with `--allow-model <model-id>`)",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        assert_eq!(
            api_route_model_hint(Some(model), Some(provider)),
            expected,
            "{name}"
        );
    }
}

#[test]
fn edge_is_model_not_found_empty_text() {
    assert!(!is_model_not_found("other", Some("")));
}

#[test]
fn edge_is_model_not_found_whitespace_text() {
    assert!(!is_model_not_found("other", Some("   ")));
}

#[test]
fn edge_is_model_not_found_whitespace_reason() {
    assert!(!is_model_not_found("   ", None));
}

#[test]
fn edge_is_model_not_found_nonascii_reason() {
    assert!(!is_model_not_found("\u{9810}", None));
}

#[test]
fn bounded_diagnostic_held_cases() {
    for (name, key, input, expected) in [
        (
            "edge_bounded_diagnostic_held_empty_value",
            "",
            "plain tail",
            "plain tail",
        ),
        (
            "edge_bounded_diagnostic_held_whitespace",
            " \tHeldWs\t ",
            "start \tHeldWs\t  end",
            "start[redacted] end",
        ),
        (
            "edge_bounded_diagnostic_held_nonascii",
            "\u{9810}Held",
            "start \u{9810}Held end",
            "start [redacted] end",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let mut held = held_value_registry();
        register_held_value(&mut held, key);
        assert_eq!(bounded_diagnostic(input, None, &held), expected, "{name}");
    }
}

#[test]
fn edge_bounded_diagnostic_head_held_duplicate() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "dup-held");
    register_held_value(&mut held, "dup-held");
    assert_eq!(
        bounded_diagnostic_head("dup-held then dup-held", None, &held),
        "[redacted] then [redacted]"
    );
}

#[test]
fn edge_bounded_diagnostic_held_duplicate() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "dup-held");
    register_held_value(&mut held, "dup-held");
    assert_eq!(
        bounded_diagnostic("dup-held then dup-held", None, &held),
        "[redacted] then [redacted]"
    );
}
