use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::redact::{
    HeldValueRegistry, RedactionDestination, finish_secret_redaction, held_value_registry,
    is_credential_key, redact_for_sink, redacted_event_value, redaction_stream,
    register_held_value, scrub_log_event, scrub_secret_chunk, scrub_secrets, unregister_held_value,
};
use wefton_foundation::server_depth::exceeds_json_depth;

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn chunked(chunks: &[&str], held: &HeldValueRegistry) -> Vec<String> {
    let mut stream = redaction_stream();
    let mut pieces: Vec<String> = chunks
        .iter()
        .map(|chunk| scrub_secret_chunk(&mut stream, chunk, held))
        .collect();
    pieces.push(finish_secret_redaction(stream, held));
    pieces
}

fn nested(levels: usize) -> JsonValue {
    let mut value = JsonValue::Array(Vec::new());
    for _ in 1..levels {
        value = JsonValue::Array(vec![value]);
    }
    value
}

fn dismantle(mut value: JsonValue) {
    loop {
        let next = match &mut value {
            JsonValue::Array(items) => items.pop(),
            JsonValue::Object(map) => map.pop_first().map(|(_, v)| v),
            _ => None,
        };
        match next {
            Some(inner) => value = inner,
            None => break,
        }
    }
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    match value {
        JsonValue::Object(m) => m.get(key).unwrap_or(&JsonValue::Null),
        _ => &JsonValue::Null,
    }
}

fn secret_run() -> String {
    "a".repeat(4097)
}

fn no_piece_has(pieces: &[String], fragment: &str) -> bool {
    pieces.iter().all(|p| !p.contains(fragment))
}

#[test]
fn edge_cap_inside_quoted_keyed_value() {
    let held = held_value_registry();
    let open = format!("password=\"{}", secret_run());
    let pieces = chunked(&[&open], &held);
    assert_eq!(pieces.concat(), "password=***");
    assert!(no_piece_has(&pieces, "aa"), "{:?}", pieces[0]);
    let pieces = chunked(&[&open, "aa\" next"], &held);
    let whole = format!("{open}aa\" next");
    assert_eq!(pieces.concat(), scrub_secrets(&whole, &held));
    assert_eq!(pieces.concat(), "password=*** next");
    assert!(no_piece_has(&pieces, "aa"));
}

#[test]
fn edge_cap_inside_bare_keyed_value() {
    let held = held_value_registry();
    let open = format!("password={}", secret_run());
    let pieces = chunked(&[&open, "aa next"], &held);
    let whole = format!("{open}aa next");
    assert_eq!(pieces.concat(), scrub_secrets(&whole, &held));
    assert_eq!(pieces.concat(), "password=*** next");
    assert!(no_piece_has(&pieces, "aa"));
}

#[test]
fn edge_cap_inside_bearer_token_and_shape_run() {
    let held = held_value_registry();
    let bearer = format!("Bearer {}", secret_run());
    let pieces = chunked(&[&bearer, "aa done"], &held);
    assert_eq!(pieces.concat(), "Bearer *** done");
    assert_eq!(
        pieces.concat(),
        scrub_secrets(&format!("{bearer}aa done"), &held)
    );
    assert!(no_piece_has(&pieces, "aa"));
    let shape = format!("ghp_{}", secret_run());
    let pieces = chunked(&[&shape, "aa done"], &held);
    assert_eq!(pieces.concat(), "*** done");
    assert_eq!(
        pieces.concat(),
        scrub_secrets(&format!("{shape}aa done"), &held)
    );
    assert!(no_piece_has(&pieces, "aa"));
}

#[test]
fn edge_finish_overlapping_held_prefix_keeps_complete_match() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "hello world");
    register_held_value(&mut held, "worldXYZ");
    let pieces = chunked(&["hello world"], &held);
    assert_eq!(pieces.concat(), "***");
    assert!(no_piece_has(&pieces, "hello"));
}

#[test]
fn edge_inner_apostrophe_in_closed_quoted_value() {
    let held = held_value_registry();
    let text = "password=\"token='hunter\"";
    let pieces = chunked(&[text], &held);
    assert_eq!(pieces.concat(), "password=***");
    assert_eq!(pieces.concat(), scrub_secrets(text, &held));
}

#[track_caller]
fn assert_stream(chunks: &[&str], held: &HeldValueRegistry, secret: &str) -> String {
    let pieces = chunked(chunks, held);
    assert_eq!(pieces.concat(), scrub_secrets(&chunks.concat(), held));
    assert!(no_piece_has(&pieces, secret), "{secret}: {pieces:?}");
    pieces.concat()
}

#[test]
fn edge_cap_url_and_akia() {
    let held = held_value_registry();
    let url = format!("http://{}:p@", "a".repeat(4097));
    assert!(
        assert_stream(&[&url], &held, "aaaa") == "http://***@",
        "redacted URL matches"
    );
    let akia = format!("-AKI\x410123456789ABCDEF-{}", "x".repeat(4080));
    let out = assert_stream(&[&akia], &held, "AKIA");
    assert_eq!(out, format!("-***-{}", "x".repeat(4080)));
}

#[test]
fn edge_cap_akia_then_dot() {
    let held = held_value_registry();
    let akia = format!("AKIA{}.{}", "A".repeat(16), "z".repeat(4091));
    let out = assert_stream(&[&akia], &held, "AKIA");
    assert_eq!(out, format!("***.{}", "z".repeat(4091)));
}

#[test]
fn edge_cap_url_password_open_then_at() {
    let held = held_value_registry();
    let open = format!("https://user:{}", "a".repeat(4097));
    assert_eq!(
        assert_stream(&[&open, "@host done"], &held, "aa"),
        "https://***@host done"
    );
}

#[test]
fn edge_cap_keyed_prefix_then_whitespace() {
    let held = held_value_registry();
    let open = format!("password={}", " ".repeat(4090));
    assert_eq!(chunked(&[&open, "hunter2 done"], &held)[0], open);
    let out = assert_stream(&[&open, "hunter2 done"], &held, "hunter2");
    assert_eq!(out, format!("{open}*** done"));
    let open = format!("token{}", " ".repeat(4096));
    assert_eq!(chunked(&[&open, ": abc next"], &held)[0], open);
    let out = assert_stream(&[&open, ": abc next"], &held, "abc");
    assert_eq!(out, format!("{open}: *** next"));
}

#[test]
fn edge_cap_authorization_bearer_keeps_keyed_mask() {
    let held = held_value_registry();
    let open = format!("Authorization: Bearer {}", "a".repeat(4097));
    let out = assert_stream(&[&open, " done"], &held, "aa");
    assert_eq!(out, "Authorization: *** *** done");
}

#[test]
fn edge_cap_bearer_whitespace_then_token() {
    let held = held_value_registry();
    let open = format!("sent Bearer{}", " ".repeat(4096));
    assert_eq!(
        assert_stream(&[&open, "tok1 ok"], &held, "tok1"),
        "sent Bearer *** ok"
    );
}

#[test]
fn edge_cap_held_value_in_keyed_prefix() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "password");
    let open = format!("password={}", "a".repeat(4097));
    let out = assert_stream(&[&open, " next"], &held, "password");
    assert_eq!(out, format!("***={} next", "a".repeat(4097)));
}

#[test]
fn edge_finish_unclosed_quote_inside_held_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "hello password=\"hun");
    let pieces = chunked(&["hello password=\"hun"], &held);
    assert_eq!(pieces.concat(), "***");
    assert!(no_piece_has(&pieces, "hello") && no_piece_has(&pieces, "hun"));
}

#[test]
fn edge_stream_every_split_matches_whole() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let texts = [
        "Authorization: \x42earer abc123SECRETvalue done",
        "x password=\"a b\" y token='c d' z",
        "see https://user:pw@host/x ok",
        "ghp\x5fabcdefghijklmnopqrstuvwxyz0123 AKI\x410123456789ABCDEF. eyJaaaaaaaa.bbbbbbbb.cccccccc!",
        "api_key = \x73k-0123456789abcdefgh end",
        "hold Held-Value-9x then xHeld-Value-9x.",
        "Bearer   tok1 , password =  'q' pwd:x;",
        "token=Bearer xyz next token=http://u:p@h z",
    ];
    for text in texts {
        let c: Vec<char> = text.chars().collect();
        let whole = scrub_secrets(text, &held);
        let part = |a: usize, b: usize| c[a..b].iter().collect::<String>();
        for i in 0..=c.len() {
            for j in i..=c.len() {
                let pieces = chunked(&[&part(0, i), &part(i, j), &part(j, c.len())], &held);
                assert_eq!(pieces.concat(), whole, "{text} split at {i}, {j}");
            }
        }
    }
}

#[test]
fn edge_cap_cut_inside_complete_match() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let matches = [
        "Authorization: \x42earer abc123SECRETvalue",
        "password=\"a b c\"",
        "https://user:pw@host",
        "ghp\x5fabcdefghijklmnopqrstuvwxyz0123",
        "AKI\x410123456789ABCDEF",
        "eyJaaaaaaaa.bbbbbbbb.cccccccc",
        "Held-Value-9x",
        "token = 'q w'",
        "token=Bearer xyz",
    ];
    for m in matches {
        let len = m.chars().count();
        for fill in 4096 - len..4096 {
            let first = format!("{m},{}", "z".repeat(fill));
            let pieces = chunked(&[&first, " end"], &held);
            let whole = scrub_secrets(&format!("{first} end"), &held);
            assert_eq!(pieces.concat(), whole, "{m} with {fill}");
        }
    }
}

#[test]
fn edge_register_whitespace_only_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, " ");
    assert_eq!(scrub_secrets("a b", &held), "a***b");
}

#[test]
fn edge_unregister_on_empty_registry() {
    let mut held = held_value_registry();
    unregister_held_value(&mut held, 0);
    assert_eq!(scrub_secrets("plain text", &held), "plain text");
    register_held_value(&mut held, "Held-Value-9x");
    assert_eq!(scrub_secrets("x Held-Value-9x", &held), "x ***");
}

#[test]
fn edge_is_credential_key_whitespace_only() {
    assert!(!is_credential_key(" "));
    assert!(!is_credential_key("\t"));
}

#[test]
fn edge_scrub_secrets_whitespace_only() {
    assert_eq!(scrub_secrets("  \t ", &held_value_registry()), "  \t ");
}

#[test]
fn edge_scrub_later_segment_bounds() {
    let held = held_value_registry();
    let a = |n: usize| "a".repeat(n);
    let cases = [
        (format!("eyJ{}.{}.{}", a(8), a(7), a(8)), false),
        (format!("eyJ{}.{}.{}", a(8), a(8), a(8)), true),
        (format!("eyJ{}.{}.{}", a(8), a(9), a(8)), true),
        (format!("eyJ{}.{}.{}", a(8), a(8), a(7)), false),
        (format!("eyJ{}.{}.{}", a(8), a(8), a(8)), true),
        (format!("eyJ{}.{}.{}", a(8), a(8), a(9)), true),
        (format!("v1.{}.{}", a(16), a(15)), false),
        (format!("v1.{}.{}", a(16), a(16)), true),
        (format!("v1.{}.{}", a(16), a(17)), true),
    ];
    for (text, masked) in cases {
        let expected = if masked {
            "***".to_string()
        } else {
            text.clone()
        };
        assert_eq!(scrub_secrets(&text, &held), expected, "{text}");
    }
}

#[test]
fn edge_log_event_zero_extra_key_and_duplicates() {
    let held = held_value_registry();
    assert_eq!(scrub_log_event(&int(0), &held), int(0));
    let event = obj(vec![("unknownField", s("password=x")), ("count", int(0))]);
    let expected = obj(vec![("unknownField", s("password=***")), ("count", int(0))]);
    assert_eq!(scrub_log_event(&event, &held), expected);
    let dup = JsonValue::Array(vec![s("token=a"), s("token=a")]);
    let masked = JsonValue::Array(vec![s("token=***"), s("token=***")]);
    assert_eq!(scrub_log_event(&dup, &held), masked);
}

#[test]
fn edge_redact_for_sink_empty_zero_extra_key_and_duplicates() {
    let held = held_value_registry();
    for destination in [RedactionDestination::Log, RedactionDestination::Audit] {
        let empty = JsonValue::Object(BTreeMap::new());
        let event = redact_for_sink(destination, &empty, &held);
        assert_eq!(redacted_event_value(&event), &empty);
        let event = redact_for_sink(destination, &s(""), &held);
        assert_eq!(redacted_event_value(&event), &s(""));
        let event = redact_for_sink(destination, &int(0), &held);
        assert_eq!(redacted_event_value(&event), &int(0));
        let extra = obj(vec![("unknownField", s("password=x"))]);
        let event = redact_for_sink(destination, &extra, &held);
        let expected = obj(vec![("unknownField", s("password=***"))]);
        assert_eq!(redacted_event_value(&event), &expected);
        let dup = JsonValue::Array(vec![s("token=a"), s("token=a")]);
        let event = redact_for_sink(destination, &dup, &held);
        let masked = JsonValue::Array(vec![s("token=***"), s("token=***")]);
        assert_eq!(redacted_event_value(&event), &masked);
    }
}

#[test]
fn edge_stream_reused_after_emission_and_empty_registry_finish() {
    let held = held_value_registry();
    let mut stream = redaction_stream();
    assert_eq!(
        scrub_secret_chunk(&mut stream, "one two ", &held),
        "one two "
    );
    assert_eq!(scrub_secret_chunk(&mut stream, "three", &held), "");
    assert_eq!(finish_secret_redaction(stream, &held), "three");
}

#[test]
fn edge_held_value_registry_starts_empty() {
    let held = held_value_registry();
    assert_eq!(
        scrub_secrets("abc Held-Value-9x", &held),
        "abc Held-Value-9x"
    );
}

#[test]
fn edge_scrub_secrets_empty_text() {
    assert_eq!(scrub_secrets("", &held_value_registry()), "");
}

#[test]
fn edge_is_credential_key_empty_exemptions_and_non_ascii() {
    let key = is_credential_key;
    assert!(!key("") && key("author") && !key("tokensBefore") && !key("tokensAfter"));
    assert!(!key("\u{5bc6}\u{78bc}"));
}

#[test]
fn edge_register_non_ascii_held_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "first-value");
    register_held_value(&mut held, "\u{9810}\u{8a2d}-secret");
    let text = "x \u{9810}\u{8a2d}-secret y";
    assert_eq!(scrub_secrets(text, &held), "x *** y");
    assert_eq!(
        scrub_secrets("first-value \u{9810}\u{8a2d}-secret", &held),
        "*** ***"
    );
}

#[test]
fn edge_register_duplicate_and_unknown_slot() {
    let mut held = held_value_registry();
    let first = register_held_value(&mut held, "dup-secret");
    let second = register_held_value(&mut held, "dup-secret");
    assert_ne!(first, second);
    let mut distinct = held_value_registry();
    register_held_value(&mut distinct, "first-value");
    register_held_value(&mut distinct, "second-value");
    unregister_held_value(&mut distinct, 99);
    assert_eq!(
        scrub_secrets("first-value second-value", &distinct),
        "*** ***"
    );
    unregister_held_value(&mut held, 99);
    unregister_held_value(&mut held, first);
    unregister_held_value(&mut held, first);
    assert_eq!(scrub_secrets("x dup-secret", &held), "x ***");
    unregister_held_value(&mut held, second);
    assert_eq!(scrub_secrets("x dup-secret", &held), "x dup-secret");
    let mut held = held_value_registry();
    let first = register_held_value(&mut held, "dup-secret");
    let second = register_held_value(&mut held, "dup-secret");
    unregister_held_value(&mut held, 99);
    unregister_held_value(&mut held, second);
    assert_eq!(scrub_secrets("x dup-secret", &held), "x ***");
    unregister_held_value(&mut held, first);
    assert_eq!(scrub_secrets("x dup-secret", &held), "x dup-secret");
}

#[test]
fn edge_scrub_shape_length_bounds() {
    let held = held_value_registry();
    let run = |n: usize| "a".repeat(n);
    let upper = |n: usize| "A".repeat(n);
    let cases: Vec<(String, bool)> = vec![
        (format!("ghp_{}", run(19)), false),
        (format!("ghp_{}", run(20)), true),
        (format!("ghp_{}", run(21)), true),
        (format!("github_pat_{}", run(19)), false),
        (format!("github_pat_{}", run(20)), true),
        (format!("github_pat_{}", run(21)), true),
        (format!("sk-{}", run(15)), false),
        (format!("sk-{}", run(16)), true),
        (format!("sk-{}", run(17)), true),
        (format!("xoxb-{}", run(9)), false),
        (format!("xoxb-{}", run(10)), true),
        (format!("xoxb-{}", run(11)), true),
        (format!("AKIA{}", upper(15)), false),
        (format!("AKIA{}", upper(16)), true),
        (format!("AKIA{}", upper(17)), false),
        (format!("eyJ{}.{}.{}", run(7), run(8), run(8)), false),
        (format!("eyJ{}.{}.{}", run(8), run(8), run(8)), true),
        (format!("eyJ{}.{}.{}", run(9), run(8), run(8)), true),
        (format!("v1.{}.{}", run(15), run(16)), false),
        (format!("v1.{}.{}", run(16), run(16)), true),
        (format!("v1.{}.{}", run(17), run(16)), true),
    ];
    let mut cases = cases;
    for prefix in ["AIza", "xai-", "hf_", "npm_"] {
        cases.push((format!("{prefix}{}", run(15)), false));
        cases.push((format!("{prefix}{}", run(16)), true));
        cases.push((format!("{prefix}{}", run(17)), true));
    }
    for (text, masked) in cases {
        let expected = if masked {
            "***".to_string()
        } else {
            text.clone()
        };
        assert_eq!(scrub_secrets(&text, &held), expected, "{text}");
    }

    // A near miss precedes two matches in the same pass. A later pass
    // must use the new offsets after both replacements.
    let mixed = format!(
        "雪 ghp_short ghp_{} / ghp_{} sk-{} end",
        run(20),
        run(21),
        run(16),
    );
    let expected = "雪 ghp_short *** / *** *** end";
    assert_eq!(scrub_secrets(&mixed, &held), expected);
    assert_eq!(
        chunked(&[&mixed[..20], &mixed[20..]], &held).concat(),
        expected
    );
}

#[test]
fn edge_scrub_log_event_scalars_and_empty_containers() {
    let held = held_value_registry();
    for scalar in [JsonValue::Null, JsonValue::Bool(true), int(-3)] {
        assert_eq!(scrub_log_event(&scalar, &held), scalar);
    }
    assert_eq!(scrub_log_event(&s("password=x"), &held), s("password=***"));
    assert_eq!(scrub_log_event(&s(""), &held), s(""));
    assert_eq!(scrub_log_event(&obj(vec![]), &held), obj(vec![]));
    let empty = JsonValue::Array(Vec::new());
    assert_eq!(scrub_log_event(&empty, &held), empty);
    let audit = redact_for_sink(RedactionDestination::Audit, &s("password=x"), &held);
    assert_eq!(redacted_event_value(&audit), &s("password=***"));
    let number = redact_for_sink(RedactionDestination::Error, &int(7), &held);
    assert_eq!(redacted_event_value(&number), &int(7));
}

#[test]
fn edge_deep_value_walkers_iterative() {
    let assert_copy = |root: &JsonValue, depth| {
        let mut node = root;
        for _ in 1..depth {
            match node {
                JsonValue::Array(items) if items.len() == 1 => node = &items[0],
                _ => panic!("unexpected nested value"),
            }
        }
        assert!(
            node == &JsonValue::Array(Vec::new()),
            "nested array is empty"
        );
    };
    let held = held_value_registry();
    let value = nested(10_000);
    let logged = scrub_log_event(&value, &held);
    assert_copy(&logged, 10_000);
    assert!(!exceeds_json_depth(&logged, Some(10_000)));
    assert!(exceeds_json_depth(&logged, Some(9_999)));
    dismantle(logged);
    dismantle(value);
    let shallow = nested(1_000);
    let event = redact_for_sink(RedactionDestination::Audit, &shallow, &held);
    assert_copy(redacted_event_value(&event), 1_000);
    assert!(!exceeds_json_depth(
        redacted_event_value(&event),
        Some(1_000)
    ));
    assert!(exceeds_json_depth(redacted_event_value(&event), Some(999)));
}

#[test]
fn edge_stream_empty_chunk_and_finish() {
    let held = held_value_registry();
    let mut stream = redaction_stream();
    assert_eq!(scrub_secret_chunk(&mut stream, "", &held), "");
    assert_eq!(finish_secret_redaction(stream, &held), "");
    assert_eq!(finish_secret_redaction(redaction_stream(), &held), "");
}

#[test]
fn edge_held_value_with_space_not_split() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "hello world");
    let pieces = chunked(&["hello world"], &held);
    assert_eq!(pieces.concat(), "***");
    let pieces = chunked(&["say hello", " world end"], &held);
    assert_eq!(pieces.concat(), "say *** end");
    assert_eq!(pieces.concat(), scrub_secrets("say hello world end", &held));
    for piece in &pieces {
        assert!(
            !piece.contains("hello") && !piece.contains("world"),
            "{piece}"
        );
    }
}

#[test]
fn edge_pending_bound_below_at_above() {
    let held = held_value_registry();
    for (n, emitted, kept) in [(4095, 0, 4095), (4096, 0, 4096), (4097, 1, 4096)] {
        let mut stream = redaction_stream();
        let out = scrub_secret_chunk(&mut stream, &"x".repeat(n), &held);
        assert_eq!(out.len(), emitted, "{n}");
        assert_eq!(finish_secret_redaction(stream, &held).len(), kept, "{n}");
    }
}

#[test]
fn edge_held_value_crossing_cap_not_split() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "hello world");
    let text = format!("hello world{}", "x".repeat(4096));
    let pieces = chunked(&[&text], &held);
    assert_eq!(pieces[0], "***");
    assert_eq!(pieces.concat(), scrub_secrets(&text, &held));
    assert_eq!(pieces.concat(), format!("***{}", "x".repeat(4096)));
    for piece in &pieces {
        assert!(
            !piece.contains("hello") && !piece.contains("world"),
            "{piece}"
        );
    }
}

#[test]
fn extra_quoted_keyed_value_split_across_chunks() {
    let held = held_value_registry();
    let pieces = chunked(&["password: \"hunter", " two\" done"], &held);
    assert_eq!(pieces.concat(), "password: *** done");
    assert!(pieces.iter().all(|p| !p.contains("hunter")), "{pieces:?}");
}

#[test]
fn extra_key_separator_split_across_chunks() {
    let held = held_value_registry();
    let pieces = chunked(&["retry password ", "= hunter2 next"], &held);
    assert_eq!(pieces.concat(), "retry password = *** next");
    let pieces = chunked(&["sent Bearer ", "tok1 ok"], &held);
    assert_eq!(pieces.concat(), "sent Bearer *** ok");
}

#[test]
fn extra_audit_keeps_prompt_metric_and_log_rule_keeps_tokens_count() {
    let held = held_value_registry();
    let data = obj(vec![
        ("promptEstimatedTokens", int(12)),
        ("tokensBefore", int(3)),
    ]);
    let audit = redact_for_sink(RedactionDestination::Audit, &data, &held);
    assert_eq!(redacted_event_value(&audit), &data);
    let log = obj(vec![
        ("max_tokens", int(5)),
        ("x_api_key", s("k")),
        ("author", s("a")),
    ]);
    let logged = scrub_log_event(&log, &held);
    assert_eq!(field(&logged, "max_tokens"), &int(5));
    assert_eq!(field(&logged, "x_api_key"), &s("***"));
    assert_eq!(field(&logged, "author"), &s("a"));
    let ui = redact_for_sink(RedactionDestination::Ui, &log, &held);
    assert_eq!(field(redacted_event_value(&ui), "author"), &s("***"));
}

#[test]
fn extra_scrub_keeps_non_ascii_text_and_shape_boundaries() {
    let held = held_value_registry();
    let text = "\u{9810}\u{8a2d}\u{95dc} token=abc ok";
    assert_eq!(
        scrub_secrets(text, &held),
        "\u{9810}\u{8a2d}\u{95dc} token=*** ok"
    );
    assert_eq!(scrub_secrets("sk-0123456789abcdef-", &held), "***-");
    let kept = "xghp_abcdefghijklmnopqrstuvwxyz";
    assert_eq!(scrub_secrets(kept, &held), kept);
}

#[test]
fn edge_quoted_credential_truncated_at_finish() {
    let held = held_value_registry();
    let pieces = chunked(&["retry password=\"hun", "ter2"], &held);
    assert_eq!(pieces.concat(), "retry password=***");
    assert!(pieces.iter().all(|p| !p.contains("hun")), "{pieces:?}");
}

#[test]
fn edge_quoted_credential_closed_across_chunks() {
    let held = held_value_registry();
    let pieces = chunked(&["retry password=\"hun", "ter2\" next"], &held);
    let whole = "retry password=\"hunter2\" next";
    assert_eq!(pieces.concat(), scrub_secrets(whole, &held));
    assert_eq!(pieces.concat(), "retry password=*** next");
}

fn twice(value: &str) -> HeldValueRegistry {
    let mut held = held_value_registry();
    register_held_value(&mut held, value);
    register_held_value(&mut held, value);
    held
}

#[test]
fn edge_scrub_secrets_repeated_secret() {
    let held = held_value_registry();
    assert_eq!(
        scrub_secrets("token=a token=a", &held),
        "token=*** token=***"
    );
}

#[test]
fn edge_log_event_blank_negative_non_ascii() {
    let held = held_value_registry();
    assert_eq!(scrub_log_event(&s("  "), &held), s("  "));
    assert_eq!(scrub_log_event(&int(-1), &held), int(-1));
    let text = s("\u{9810} password=x");
    assert_eq!(scrub_log_event(&text, &held), s("\u{9810} password=***"));
}

#[test]
fn edge_log_event_held_values() {
    let held = twice("s3cr3t-v");
    let event = obj(vec![("note", s("x s3cr3t-v"))]);
    let expected = obj(vec![("note", s("x ***"))]);
    assert_eq!(scrub_log_event(&event, &held), expected);
}

#[test]
fn edge_chunk_blank_non_ascii_and_repeated() {
    let held = held_value_registry();
    assert_eq!(chunked(&["   "], &held).concat(), "   ");
    let pieces = chunked(&["\u{9810} password=x ", "\u{9810} done"], &held);
    assert_eq!(pieces.concat(), "\u{9810} password=*** \u{9810} done");
    let pieces = chunked(&["token=a ", "token=a "], &held);
    assert_eq!(pieces.concat(), "token=*** token=*** ");
    assert!(no_piece_has(&pieces, "=a"));
}

#[test]
fn edge_chunk_and_finish_duplicate_held_value() {
    let held = twice("s3cr3t-v");
    let pieces = chunked(&["x s3cr", "3t-v end"], &held);
    assert_eq!(pieces.concat(), "x *** end");
    let pieces = chunked(&["x s3cr"], &held);
    assert_eq!(pieces.concat(), "x ***");
}

#[test]
fn edge_redact_for_sink_null_blank_negative_non_ascii() {
    let held = held_value_registry();
    let text = s("\u{9810} password=x");
    let masked = s("\u{9810} password=***");
    for destination in [RedactionDestination::Log, RedactionDestination::Audit] {
        for (value, expected) in [
            (JsonValue::Null, JsonValue::Null),
            (s("  "), s("  ")),
            (int(-1), int(-1)),
            (JsonValue::Bool(true), JsonValue::Bool(true)),
            (text.clone(), masked.clone()),
        ] {
            let event = redact_for_sink(destination, &value, &held);
            assert_eq!(redacted_event_value(&event), &expected);
        }
    }
}

#[test]
fn edge_redact_for_sink_held_values() {
    let held = twice("s3cr3t-v");
    for destination in [RedactionDestination::Log, RedactionDestination::Audit] {
        let event = redact_for_sink(destination, &s("x s3cr3t-v"), &held);
        assert_eq!(redacted_event_value(&event), &s("x ***"));
    }
}

#[test]
fn edge_long_alnum_run_is_linear() {
    let held = held_value_registry();
    let chunk = "a".repeat(4096);
    let mut stream = redaction_stream();
    let mut pieces = Vec::new();
    for _ in 0..256 {
        pieces.push(scrub_secret_chunk(&mut stream, &chunk, &held));
    }
    pieces.push(finish_secret_redaction(stream, &held));
    assert_eq!(pieces.concat(), "a".repeat(256 * 4096));
}
