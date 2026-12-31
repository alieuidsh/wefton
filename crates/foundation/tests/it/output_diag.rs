use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::output_sanitize::{
    CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text, sanitize_output_value,
};
use wefton_foundation::redact::{held_value_registry, register_held_value};
use wefton_foundation::runtime_diag::{
    api_route_model_hint, bounded_diagnostic, bounded_diagnostic_head, diagnostic_head_limit,
    diagnostic_limit, is_model_not_found, strip_ansi,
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
fn t14_strips_csi_with_parameters() {
    let input = "\u{1b}[1;33mok\u{1b}[0m";
    for opts in all_opts() {
        assert_eq!(sanitize_output_text(input, &opts), "ok");
    }
}

#[test]
fn t14_output_csi_strips_private_parameter() {
    let opts = OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Span,
    };
    assert_eq!(sanitize_output_text("\u{1b}[>4mX", &opts), "X");
}

#[test]
fn t14_pty_csi_keeps_private_parameter() {
    let opts = OutputSanitizeOptions {
        csi_pattern: CsiPattern::Pty,
        osc_newline: OscNewline::Span,
    };
    assert_eq!(sanitize_output_text("\u{1b}[>4mX", &opts), "\u{1b}[>4mX");
}

#[test]
fn t14_osc_bel_terminator() {
    let input = "a\u{1b}]0;title\u{07}b";
    for opts in all_opts() {
        assert_eq!(sanitize_output_text(input, &opts), "ab");
    }
}

#[test]
fn t14_osc_st_terminator() {
    let input = "a\u{1b}]0;title\u{1b}\\b";
    for opts in all_opts() {
        assert_eq!(sanitize_output_text(input, &opts), "ab");
    }
}

#[test]
fn t14_osc_unterminated_span_consumes_newline() {
    let opts = OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Span,
    };
    assert_eq!(sanitize_output_text("a\u{1b}]0;title\nnext", &opts), "a");
}

#[test]
fn t14_osc_unterminated_stop_keeps_next_line() {
    let opts = OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Stop,
    };
    assert_eq!(
        sanitize_output_text("a\u{1b}]0;title\nnext", &opts),
        "a\nnext"
    );
}

#[test]
fn t14_crlf_and_bare_cr_become_lf() {
    let input = "a\r\nb\rc";
    for opts in all_opts() {
        assert_eq!(sanitize_output_text(input, &opts), "a\nb\nc");
    }
}

#[test]
fn t14_nul_removed() {
    let opts = all_opts()[0];
    assert_eq!(sanitize_output_text("a\0b", &opts), "ab");
}

#[test]
fn t14_value_sanitize_depth_100k_iterative() {
    let opts = all_opts()[0];
    let mut depth = JsonValue::String("\u{1b}[31mx\r\n".to_string());
    for _ in 0..100_000 {
        depth = JsonValue::Array(vec![depth]);
    }
    let out = sanitize_output_value(depth, &opts);
    let mut cur = out;
    for _ in 0..100_000 {
        let JsonValue::Array(mut items) = cur else {
            panic!("expected array nesting");
        };
        cur = items.pop().unwrap();
    }
    assert_eq!(cur, JsonValue::String("x\n".to_string()));
}

#[test]
fn t14_value_sanitize_strings_only() {
    let opts = all_opts()[0];
    let mut obj = BTreeMap::new();
    obj.insert("text".to_string(), JsonValue::String("a\r\n".to_string()));
    obj.insert("n".to_string(), JsonValue::Number(JsonNumber::Signed(3)));
    obj.insert("ok".to_string(), JsonValue::Bool(true));
    obj.insert("none".to_string(), JsonValue::Null);
    let out = sanitize_output_value(JsonValue::Object(obj), &opts);
    let JsonValue::Object(map) = out else {
        panic!("object");
    };
    assert_eq!(map.get("text"), Some(&JsonValue::String("a\n".to_string())));
    assert_eq!(
        map.get("n"),
        Some(&JsonValue::Number(JsonNumber::Signed(3)))
    );
    assert_eq!(map.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(map.get("none"), Some(&JsonValue::Null));
}

#[test]
fn bounded_diagnostic_redacts_secret_cases() {
    for (name, input) in [
        (
            "b7_bounded_diagnostic_redacts_aiza",
            "before AIzaSyB0123456789abcd after",
        ),
        (
            "b7_bounded_diagnostic_redacts_xai",
            "before xai-0123456789abcdef after",
        ),
        (
            "b7_bounded_diagnostic_redacts_hf",
            "before hf_0123456789abcdefgh after",
        ),
        (
            "b7_bounded_diagnostic_redacts_npm",
            "before npm_0123456789abcdefg after",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let empty = held_value_registry();
        assert_eq!(
            bounded_diagnostic(input, None, &empty),
            "before [redacted] after",
            "{name}"
        );
    }
}

#[test]
fn b7_bounded_diagnostic_redacts_held_key() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Key-Value-17");
    assert_eq!(
        bounded_diagnostic("auth with Held-Key-Value-17 failed", None, &held),
        "auth with [redacted] failed"
    );
}

#[test]
fn b7_bounded_diagnostic_head_redacts_new_shapes() {
    let empty = held_value_registry();
    let text =
        "AIzaSyB0123456789abcd xai-0123456789abcdef hf_0123456789abcdefgh npm_0123456789abcdefg";
    assert_eq!(
        bounded_diagnostic_head(text, None, &empty),
        "[redacted] [redacted] [redacted] [redacted]"
    );
}

#[test]
fn f25_head_keeps_start_and_redacts_across_cut() {
    let empty = held_value_registry();
    let text = format!(
        "error {}{}",
        "a ".repeat(235),
        "api_key=\x65xample-secret-value and later text"
    );
    let out = bounded_diagnostic_head(&text, None, &empty);
    assert!(out.starts_with("error "));
    assert_eq!(out.encode_utf16().count(), diagnostic_head_limit());
    assert_eq!(
        out.find("example-secret-value"),
        None,
        "credential must be redacted in head"
    );
    let basic = bounded_diagnostic_head("Authorization: Basic YWxwaGE6c2VjcmV0", None, &empty);
    assert_eq!(basic, "Authorization: Basic [redacted]");
    let json = bounded_diagnostic_head("{\"token\":\"private value with spaces", None, &empty);
    assert_eq!(json, "{\"token\":\"[redacted]");
}

#[test]
fn f25_tail_capped_at_limit() {
    let empty = held_value_registry();
    let text = (0..800)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\nEND";
    let out = bounded_diagnostic(&text, None, &empty);
    assert_eq!(out.len(), diagnostic_limit());
    assert!(out.ends_with("END"));
    assert_eq!(bounded_diagnostic("short line", None, &empty), "short line");
}

#[test]
fn f25_empty_text_gives_empty() {
    let empty = held_value_registry();
    assert_eq!(bounded_diagnostic("", None, &empty), "");
}

#[test]
fn f25_credential_shapes_redacted() {
    let empty = held_value_registry();
    let cases = [
        (
            "Authorization: \x42earer abcDEF123456token",
            "Authorization: Bearer [redacted]",
        ),
        (
            "key sk\x2dproj-AbCdEf0123456789xyz used",
            "key [redacted] used",
        ),
        (
            "TEST_PROVIDER_API_KEY=or-v1-secretvalue99",
            "TEST_PROVIDER_API_KEY=[redacted]",
        ),
        (
            "EXAMPLE_SERVER_PASSWORD: hunter2hunter2",
            "EXAMPLE_SERVER_PASSWORD: [redacted]",
        ),
        (
            "connect https://example:s3cretpass@api.example.test/v1",
            "connect https://[redacted]@api.example.test/v1",
        ),
        (
            "token blob ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcd",
            "token blob [redacted]",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(bounded_diagnostic(input, None, &empty), expected, "{input}");
    }
}

#[test]
fn f25_ordinary_failure_text_kept() {
    let empty = held_value_registry();
    let text = "error: model not found\nexit 2";
    assert_eq!(bounded_diagnostic(text, None, &empty), text);
}

#[test]
fn f25_quoted_and_json_credentials_redacted() {
    let empty = held_value_registry();
    let cases = [
        ("password='example-secret'", "password='[redacted]'"),
        ("TOKEN=\"secret with spaces\"", "TOKEN=\"[redacted]\""),
        (
            "{\"password\":\"example-secret\",\"nested\":{\"api_key\":\"secret with spaces\"}}",
            "{\"password\":\"[redacted]\",\"nested\":{\"api_key\":\"[redacted]\"}}",
        ),
        (
            "{\"PASSWORD\":\"escaped\\\"secret\"}",
            "{\"PASSWORD\":\"[redacted]\"}",
        ),
        ("'secret': 'line one\nline two'", "'secret': '[redacted]'"),
    ];
    for (input, expected) in cases {
        assert_eq!(bounded_diagnostic(input, None, &empty), expected, "{input}");
    }
    assert_eq!(
        bounded_diagnostic("{\"status\":\"failed\"}", None, &empty),
        "{\"status\":\"failed\"}"
    );
}

#[test]
fn f25_json_scalar_credentials_redacted() {
    let empty = held_value_registry();
    let text = "{\"password\":123456,\"token\":false,\"secret\":null,\"status\":\"failed\"}";
    let out = bounded_diagnostic(text, None, &empty);
    assert_eq!(
        out,
        "{\"password\":\"[redacted]\",\"token\":\"[redacted]\",\"secret\":\"[redacted]\",\"status\":\"failed\"}"
    );
}

#[test]
fn f25_strip_ansi_before_cut() {
    let empty = held_value_registry();
    let coloured = "\u{1b}[31mError:\u{1b}[0m 404 model not found \u{1b}]0;title\u{07}\u{1b}[1;33mapi_key=abcdef123456\u{1b}[0m";
    assert_eq!(
        strip_ansi(coloured),
        "Error: 404 model not found api_key=abcdef123456"
    );
    assert_eq!(
        bounded_diagnostic(coloured, None, &empty),
        "Error: 404 model not found api_key=[redacted]"
    );
    assert_eq!(strip_ansi("[31mred[0m text\u{1b}[3"), "red text");
    assert_eq!(strip_ansi("a\tb\nc\u{07}"), "a\tb\nc");
}

#[test]
fn f25_tail_cut_never_inside_colour_code() {
    let empty = held_value_registry();
    let long = format!(
        "{}{}{} failed\u{1b}[0m",
        "x ".repeat(50),
        "\u{1b}[31m",
        "y".repeat(5)
    );
    assert_eq!(
        bounded_diagnostic(&long, Some(14), &empty),
        "x yyyyy failed"
    );
    let tail = bounded_diagnostic(&long, Some(20), &empty);
    assert!(!tail.contains('\u{1b}'));
    assert!(tail.split('[').skip(1).all(|rest| {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits == 0 || !rest[digits..].starts_with('m')
    }));
}

#[test]
fn edge_diagnostic_empty_held_registry() {
    let held = held_value_registry();
    assert_eq!(bounded_diagnostic("plain", None, &held), "plain");
}

#[test]
fn edge_api_route_provider_id() {
    assert!(api_route_model_hint(None, Some("p-1")).contains("p-1"));
}

#[test]
fn edge_model_not_found_optional_text() {
    assert!(is_model_not_found(
        "other",
        Some("error X (model_not_found): y")
    ));
}

#[test]
fn f25_api_route_model_hint_text() {
    let with = api_route_model_hint(Some("m-1"), Some("p-1"));
    assert!(with.starts_with(
        "the provider did not find model m-1; check the provider's model list, then `wefton api-route set --provider p-1 --model <model-id> --actor human:<name>`"
    ));
    let none = api_route_model_hint(None, None);
    assert!(none.contains("model <model>;"));
    assert!(none.contains("--provider <provider-id>"));
}

#[test]
fn f25_is_model_not_found() {
    assert!(is_model_not_found("model_not_found", None));
    assert!(is_model_not_found("", Some("error X (model_not_found): y")));
    assert!(!is_model_not_found("rate_limited", Some("nothing")));
}

#[test]
fn f25_strip_ansi_orphan_sgr() {
    assert_eq!(strip_ansi("[31mE"), "E");
}

#[test]
fn f25_diagnostic_limits() {
    assert_eq!(diagnostic_limit(), 2048);
    assert_eq!(diagnostic_head_limit(), 500);
}

#[test]
fn f25_tail_cuts_on_char_boundary() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(3000);
    let out = bounded_diagnostic(&text, None, &empty);
    assert_eq!(out.chars().count(), 2048);
    assert!(out.chars().all(|c| c == '\u{9810}'));
}

#[test]
fn f25_head_cuts_on_char_boundary() {
    let empty = held_value_registry();
    let text = "\u{9810}".repeat(600);
    let out = bounded_diagnostic_head(&text, None, &empty);
    assert_eq!(out.chars().count(), 500);
    assert!(out.chars().all(|c| c == '\u{9810}'));
}
