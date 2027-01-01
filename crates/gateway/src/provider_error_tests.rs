use super::{ErrorEnd, ProviderFault};
use serde_json::{json, Value};

struct Row {
    /// Whose answer, and where the form comes from. "seen": a real answer.
    /// "documented": the provider's own pages. "reported": in public reports
    /// of users. "assumed": the form is known, these words were not found.
    from: &'static str,
    status: u16,
    model: &'static str,
    body: String,
    missing: bool,
}

fn row(from: &'static str, status: u16, model: &'static str, body: Value, missing: bool) -> Row {
    Row {
        from,
        status,
        model,
        body: body.to_string(),
        missing,
    }
}

fn is_missing(row: &Row) -> bool {
    matches!(
        ProviderFault::of(row.status, &row.body, row.model, ErrorEnd::Whole, None),
        ProviderFault::ModelUnknown { .. }
    )
}

/// Which refusals mean "this entry's model is not there", and which stay the
/// caller's own.
#[test]
fn a_missing_model_is_told_from_a_request_no_provider_would_take() {
    let openai = |message: &str, kind: &str, param: Value, code: Value| json!({"error": {"message": message, "type": kind, "param": param, "code": code}});
    let invalid = "invalid_request_error";
    let gone = [
        row(
            "OpenRouter, seen",
            400,
            "no-such-model-live-trial",
            json!({"error": {"message": "no-such-model-live-trial is not a valid model ID", "code": 400},
                   "user_id": "user_made_up"}),
            true,
        ),
        row(
            "Groq, reported",
            400,
            "llama3-70b-8192",
            openai(
                "The model `llama3-70b-8192` has been decommissioned and is no longer supported. Please refer to https://console.groq.com/docs/deprecations for a recommendation on which model to use instead.",
                invalid,
                Value::Null,
                json!("model_decommissioned"),
            ),
            true,
        ),
        row(
            "Groq, assumed: the same words without the code",
            400,
            "llama3-70b-8192",
            openai(
                "The model `llama3-70b-8192` has been decommissioned and is no longer supported.",
                invalid,
                Value::Null,
                Value::Null,
            ),
            true,
        ),
        row(
            "OpenAI, assumed",
            404,
            "gpt-none",
            openai(
                "The model `gpt-none` does not exist or you do not have access to it.",
                invalid,
                Value::Null,
                json!("model_not_found"),
            ),
            true,
        ),
        row(
            "OpenAI, assumed: as a 400",
            400,
            "gpt-none",
            openai("invalid model ID", invalid, Value::Null, Value::Null),
            true,
        ),
        row(
            "Mistral, documented",
            400,
            "mistral-none",
            json!({"object": "error", "message": "Invalid model: mistral-none", "type": "invalid_model",
                   "param": null, "code": "1500"}),
            true,
        ),
        row(
            "Mistral, documented: the other form of its pages",
            400,
            "mistral-none",
            openai("Unknown model", invalid, json!("model"), json!("unknown_model")),
            true,
        ),
        row(
            "Gemini, reported",
            404,
            "gemini-none",
            json!([{"error": {"code": 404, "status": "NOT_FOUND",
                "message": "models/gemini-none is not found for API version v1beta, or is not supported for generateContent."}}]),
            true,
        ),
        row(
            "Gemini, assumed: as a 400",
            400,
            "gemini-none",
            json!([{"error": {"code": 400, "status": "INVALID_ARGUMENT",
                "message": "models/gemini-none is not found for API version v1beta, or is not supported for generateContent."}}]),
            true,
        ),
        row(
            "Anthropic, assumed",
            404,
            "claude-none",
            json!({"type": "error", "error": {"type": "not_found_error", "message": "model: claude-none"}}),
            true,
        ),
        row(
            "NIM, assumed",
            410,
            "maker/old-model",
            json!({"status": 410, "title": "Gone",
                "detail": "The model 'maker/old-model' has reached its end of life on 2026-10-01 and is no longer available."}),
            true,
        ),
        row(
            "any, assumed: the id without its maker, a 422",
            422,
            "maker/old-model:free",
            json!({"error": {"message": "old-model is currently unavailable"}}),
            true,
        ),
        row(
            "Ollama, assumed",
            400,
            "tiny",
            json!({"error": "model 'tiny' not found"}),
            true,
        ),
    ];
    let own = [
        row(
            "OpenAI, reported: a parameter",
            400,
            "o-large",
            openai(
                "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
                invalid,
                json!("max_tokens"),
                json!("unsupported_parameter"),
            ),
            false,
        ),
        row(
            "any, assumed: the same words with no other field",
            400,
            "o-large",
            json!({"error": {"message":
                "Unsupported parameter: 'max_tokens' is not supported with this model."}}),
            false,
        ),
        row(
            "OpenAI, assumed: too long",
            400,
            "gpt-x",
            openai(
                "This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.",
                invalid,
                json!("messages"),
                json!("context_length_exceeded"),
            ),
            false,
        ),
        row(
            "any, assumed: too long, the model named",
            400,
            "gpt-x",
            json!({"error": {"message": "The context length of 9000 tokens is not supported by model gpt-x"}}),
            false,
        ),
        row(
            "any, assumed: refused content",
            400,
            "gpt-x",
            openai(
                "Invalid prompt for model gpt-x: flagged by our usage policy",
                invalid,
                Value::Null,
                json!("content_policy_violation"),
            ),
            false,
        ),
        row(
            "any, assumed: a tool",
            400,
            "gpt-x",
            json!({"error": {"message": "Invalid schema for function 'model_lookup' of model gpt-x"}}),
            false,
        ),
        row(
            "any, assumed: a parameter of the model",
            400,
            "gpt-x",
            json!({"error": {"message": "Invalid model parameters"}}),
            false,
        ),
        row(
            "any, assumed: a picture",
            400,
            "gpt-x",
            json!({"error": {"message": "Image input is not supported by model gpt-x"}}),
            false,
        ),
        row(
            "Gemini, seen: a field it does not know",
            400,
            "gemini-x",
            json!([{"error": {"code": 400, "status": "INVALID_ARGUMENT",
                "message": "Invalid JSON payload received. Unknown name \"store\": Cannot find field."}}]),
            false,
        ),
        row(
            "any, assumed: the plan",
            400,
            "gpt-x",
            json!({"error": {"message": "this model is not allowed on your plan"}}),
            false,
        ),
        row(
            "Mistral, assumed: the request quoted back beside the error",
            422,
            "mistral-x",
            json!({"object": "error", "type": "invalid_request_error", "message": {"detail": [
                {"loc": ["body", "messages"], "msg": "Input should be a valid list",
                 "input": "the model mistral-x does not exist, unknown model"}]}}),
            false,
        ),
        row(
            "any, assumed: the request quoted inside the message",
            400,
            "gpt-x",
            json!({"error": {"message": "Could not read \"unknown model gpt-x\" as a list"}}),
            false,
        ),
        row(
            "any, assumed: the request quoted back in another field",
            400,
            "gpt-x",
            json!({"error": {"message": "bad request"}, "request": "unknown model gpt-x, model_not_found"}),
            false,
        ),
        row(
            "any, assumed: a 410 that names no model",
            410,
            "gpt-x",
            json!({"status": 410, "title": "Gone"}),
            false,
        ),
        row(
            "any, assumed: another status",
            413,
            "gpt-x",
            json!({"error": {"message": "unknown model gpt-x"}}),
            false,
        ),
    ];
    for row in gone.iter().chain(&own) {
        assert_eq!(
            is_missing(row),
            row.missing,
            "{}: {} {}",
            row.from,
            row.status,
            row.body
        );
    }
}

/// A spent account is told from a busy rate: 402 always, 429 only when it
/// names quota exhaustion. A 429 about the rate stays busy.
#[test]
fn a_spent_account_is_told_from_a_busy_rate() {
    let fault = |status: u16, body: Value| {
        ProviderFault::of(status, &body.to_string(), "m", ErrorEnd::Whole, None)
    };
    let spent =
        |status: u16, body: Value| matches!(fault(status, body), ProviderFault::UsedUp { .. });
    // 402 is always the spent account, whatever it says.
    assert!(spent(402, json!({"error": {"message": "quota spent"}})));
    assert!(spent(402, json!({"error": {"message": "slow down"}})));
    assert!(spent(402, json!({})));
    // 429 with an exact spent code, in any field.
    for code in [
        "insufficient_quota",
        "billing_hard_limit_reached",
        "insufficient_funds",
        "insufficient_balance",
        "out_of_credits",
        "insufficient_credits",
    ] {
        for body in [
            json!({"error": {"message": "slow", "code": code}}),
            json!({"error": {"message": "slow", "type": code}}),
            json!({"error": {"message": "slow", "status": code}}),
        ] {
            assert!(spent(429, body), "{code}");
        }
    }
    // Only exact values count: another letter case or other separators
    // say nothing, and the 429 stays busy.
    for code in [
        "Insufficient-Quota",
        "INSUFFICIENT_QUOTA",
        "insufficient quota",
    ] {
        let body = json!({"error": {"message": "slow", "code": code}});
        assert!(
            matches!(fault(429, body.clone()), ProviderFault::Busy { .. }),
            "{code}"
        );
    }
    // 429 with spent words in the message.
    for message in [
        "Billing hard limit has been reached",
        "insufficient funds in the account",
        "insufficient balance for this call",
        "out of credits for this month",
    ] {
        assert!(
            spent(429, json!({"error": {"message": message}})),
            "{message}"
        );
    }
    // A 429 about the rate stays busy, also with "quota" in it.
    for body in [
        json!({"error": {"message": "slow down", "code": 429}}),
        json!({"error": {"message": "Rate limit exceeded, retry in 5s"}}),
        json!({"error": {"message": "Quota exceeded for quota metric, retry after 60s"}}),
        json!({"error": {"message": "You exceeded your current quota, please check your plan and billing details."}}),
        json!({"error": {"message": "too many requests"}}),
        json!({"error": {"message": "slow", "code": "rate_limit_exceeded"}}),
        json!({"error": {"message": "slow", "code": "quota_exceeded"}}),
        // A known code of the rate decides before words of a spent account.
        json!({"error": {"message": "You exceeded your current quota", "code": "rate_limit_exceeded"}}),
    ] {
        assert!(
            matches!(fault(429, body.clone()), ProviderFault::Busy { .. }),
            "{body}"
        );
    }
    // Other statuses are never the spent account by name.
    assert!(!spent(
        500,
        json!({"error": {"message": "slow", "code": "insufficient_quota"}})
    ));
    assert!(!spent(
        400,
        json!({"error": {"message": "slow", "code": "insufficient_quota"}})
    ));
}

/// Every kind is told apart: by status, refined by known type/code values and
/// known phrases in the message. Unknown means by status.
#[test]
fn every_refusal_has_its_kind() {
    let fault =
        |status: u16, body: &str| ProviderFault::of(status, body, "m", ErrorEnd::Whole, None);
    let openai = |message: &str, kind: &str, code: Value| {
        json!({"error": {"message": message, "type": kind, "code": code}}).to_string()
    };
    // By status alone.
    assert!(matches!(
        fault(401, "{}"),
        ProviderFault::KeyRefused { status: 401 }
    ));
    // A 403 is the refused key only with an exact auth code beside it.
    assert!(matches!(
        fault(403, "{}"),
        ProviderFault::RequestRefused { status: 403 }
    ));
    assert!(matches!(
        fault(
            403,
            &json!({"error": {"message": "no", "code": "invalid_api_key"}}).to_string()
        ),
        ProviderFault::KeyRefused { status: 403 }
    ));
    assert!(matches!(
        fault(403, "forbidden"),
        ProviderFault::RequestRefused { status: 403 }
    ));
    assert!(matches!(
        fault(404, "{}"),
        ProviderFault::ModelUnknown { status: 404 }
    ));
    assert!(matches!(
        fault(408, "{}"),
        ProviderFault::ServerTrouble { status: 408 }
    ));
    assert!(matches!(
        fault(500, "{}"),
        ProviderFault::ServerTrouble { status: 500 }
    ));
    assert!(matches!(
        fault(503, "Service Unavailable"),
        ProviderFault::ServerTrouble { status: 503 }
    ));
    assert!(matches!(
        fault(405, "{}"),
        ProviderFault::RequestRefused { status: 405 }
    ));
    assert!(matches!(
        fault(307, ""),
        ProviderFault::Unreadable { status: 307 }
    ));
    // A context that is too long, by code and by phrase.
    for body in [
        openai(
            "too long",
            "invalid_request_error",
            json!("context_length_exceeded"),
        ),
        openai(
            "This model's maximum context length is 8192 tokens.",
            "invalid_request_error",
            Value::Null,
        ),
        "maximum context length reached".to_owned(),
    ] {
        assert!(
            matches!(fault(400, &body), ProviderFault::ContextTooLong { .. }),
            "{body}"
        );
    }
    // Refused content, by code and by phrase.
    for body in [
        openai(
            "no",
            "invalid_request_error",
            json!("content_policy_violation"),
        ),
        openai(
            "flagged by moderation",
            "invalid_request_error",
            Value::Null,
        ),
    ] {
        assert!(
            matches!(fault(400, &body), ProviderFault::ContentRefused { .. }),
            "{body}"
        );
    }
    // Anything else refused is the caller's own: malformed JSON, HTML, a bare
    // code, or plain text all classify by status, and none is copied.
    for body in [
        r#"{"error":{"code":400,"message":"{\"user_id\":\"x\""#.to_owned(),
        "<html><body>bad gateway</body></html>".to_owned(),
        "model_not_found".to_owned(),
        "provider says no".to_owned(),
    ] {
        let refused = fault(400, &body);
        assert!(
            matches!(
                refused,
                ProviderFault::RequestRefused { .. } | ProviderFault::ModelUnknown { .. }
            ),
            "{body}: {refused:?}"
        );
    }
    // A bare missing-model code in plain text.
    assert!(matches!(
        fault(400, "model_not_found"),
        ProviderFault::ModelUnknown { .. }
    ));
    // Only the error's own message field is looked at: "not found" beside it
    // does not make a missing model.
    assert!(matches!(
        fault(
            400,
            r#"{"error":{"message":"bad field"},"request":"unknown model m, model_not_found"}"#
        ),
        ProviderFault::RequestRefused { .. }
    ));
    // Cut at the limit, or ended mid-connection: unreadable either way, with
    // the status seen.
    let cut = format!(
        "{{\"user_id\":\"user_made_up_account\",\"error\":{{\"message\":\"failed\"}},\"padding\":\"{}\"}}",
        "p".repeat(2 * 1024 * 1024)
    );
    for (end, status) in [(ErrorEnd::Cut, 500), (ErrorEnd::Broken, 400)] {
        let fault = ProviderFault::of(status, &cut[..1024 * 1024], "m", end, None);
        assert_eq!(fault, ProviderFault::Unreadable { status });
        assert!(!fault.sentence_en().contains("user_made_up_account"));
    }
}

/// A stream error frame carries no HTTP status: a numeric code in it stands
/// for the status, else the kind's own. Nothing of the frame is copied.
#[test]
fn a_stream_error_frame_is_classified_without_a_status() {
    let frame = |payload: &str| ProviderFault::of_frame(payload, "m");
    assert_eq!(
        frame(r#"{"error":{"message":"slow","code":429}}"#),
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: None
        }
    );
    assert_eq!(
        frame(r#"{"error":{"message":"slow","code":"insufficient_quota"}}"#),
        ProviderFault::UsedUp { status: 429 }
    );
    assert_eq!(
        frame(r#"{"type":"error","error":{"type":"overloaded_error","message":"overloaded"}}"#),
        ProviderFault::ServerTrouble { status: 500 }
    );
    assert_eq!(
        frame(r#"{"error":{"message":"maximum context length reached"}}"#),
        ProviderFault::ContextTooLong { status: 400 }
    );
    assert_eq!(
        frame(r#"{"error":{"type":"authentication_error","message":"bad key"}}"#),
        ProviderFault::KeyRefused { status: 401 }
    );
    // Nothing of a hostile frame reaches the sentence.
    let hostile =
        frame(r#"{"error":{"message":"user_zirconium_account failed","type":"zirconium_error"}}"#);
    assert!(!hostile.sentence_en().contains("zirconium"));
    assert!(!hostile.openai().to_string().contains("zirconium"));
    assert!(!hostile.anthropic().to_string().contains("zirconium"));
}

/// Every kind renders one English sentence, one Traditional Chinese sentence
/// for the leader, and both error forms with fixed type and code of ours.
#[test]
fn every_kind_renders_its_sentence_and_both_forms() {
    let faults = [
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: None,
        },
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: Some(7),
        },
        ProviderFault::UsedUp { status: 402 },
        ProviderFault::KeyRefused { status: 401 },
        ProviderFault::ModelUnknown { status: 404 },
        ProviderFault::ContextTooLong { status: 400 },
        ProviderFault::ContentRefused { status: 400 },
        ProviderFault::RequestRefused { status: 400 },
        ProviderFault::ServerTrouble { status: 500 },
        ProviderFault::Unreadable { status: 502 },
    ];
    for fault in faults {
        let en = fault.sentence_en();
        assert!(en.is_ascii(), "{fault:?}");
        assert!(!en.contains(['\r', '\n']), "{fault:?}");
        assert!(!fault.sentence_zh().is_empty(), "{fault:?}");
        let openai = fault.openai();
        assert_eq!(openai["error"]["message"], en, "{fault:?}");
        assert!(openai["error"]["type"].is_string(), "{fault:?}");
        assert!(openai["error"]["code"].is_string(), "{fault:?}");
        let anthropic = fault.anthropic();
        assert_eq!(anthropic["type"], "error", "{fault:?}");
        assert_eq!(anthropic["error"]["message"], en, "{fault:?}");
        assert!(anthropic["error"]["type"].is_string(), "{fault:?}");
    }
    // A busy provider that named its seconds says them; the number is ours
    // to state, from the header.
    assert!(ProviderFault::Busy {
        status: 429,
        retry_after_secs: Some(7)
    }
    .sentence_en()
    .contains("7 seconds"));
}

/// The context-too-long sentence and code match pi 1.10.0's own
/// overflow patterns, in every form we send: the error answer and the
/// error frame, in both APIs. Held beside our text are pi's patterns
/// verbatim (`OVERFLOW_PATTERNS` and `NON_OVERFLOW_PATTERNS` in the pi
/// 1.10.0 bundle, `../ai/src/utils/overflow.ts`): what matches an
/// overflow pattern and no non-overflow pattern is compacted by pi.
#[test]
fn context_too_long_holds_the_words_pi_shorts_itself_by() {
    use regex::Regex;
    // pi appends `/.../i`; the Rust `regex` crate spells it `(?i)`.
    let overflow = [
        Regex::new(r"(?i)prompt (?:is )?too long").unwrap(),
        Regex::new(r"(?i)context[_ ]length[_ ]exceeded").unwrap(),
    ];
    let non_overflow = [
        Regex::new(r"(?i)^(Throttling error|Service unavailable):").unwrap(),
        Regex::new(r"(?i)rate limit").unwrap(),
        Regex::new(r"(?i)too many requests").unwrap(),
    ];
    let fault = ProviderFault::ContextTooLong { status: 400 };
    assert!(
        fault.sentence_en().contains("maximum context length"),
        "{}",
        fault.sentence_en()
    );
    assert_eq!(fault.openai()["error"]["code"], "context_length_exceeded");
    // Every form we send: the OpenAI and Anthropic error answers (the
    // stream error frames carry these same payloads).
    for (name, form) in [
        ("openai", fault.openai().to_string()),
        ("anthropic", fault.anthropic().to_string()),
    ] {
        assert!(
            overflow.iter().any(|pattern| pattern.is_match(&form)),
            "{name}: no overflow pattern of pi matches our form: {form}"
        );
        for pattern in &non_overflow {
            assert!(
                !pattern.is_match(&form),
                "{name}: pi would exclude our form: {form}"
            );
        }
    }
}

/// Context overflow is told by the exact code and by the providers' own
/// phrases, Anthropic's and Gemini's included: pi compacts instead of
/// stopping, whatever the upstream says it with.
#[test]
fn context_overflow_is_told_in_every_form_the_tests_know() {
    let fault = |status: u16, body: Value| {
        ProviderFault::of(status, &body.to_string(), "m", ErrorEnd::Whole, None)
    };
    let too_long = |status: u16, body: Value| {
        matches!(fault(status, body), ProviderFault::ContextTooLong { .. })
    };
    // By exact code.
    assert!(too_long(
        400,
        json!({"error": {"message": "too long", "code": "context_length_exceeded"}})
    ));
    assert!(too_long(
        400,
        json!({"error": {"message": "too large", "code": "request_too_large"}})
    ));
    // Anthropic's words, looked at case-blind.
    for message in [
        "prompt is too long: 208000 tokens > 200000 maximum",
        "Prompt Is Too Long",
        "prompt too long for this model",
    ] {
        assert!(
            too_long(
                400,
                json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}})
            ),
            "{message}"
        );
    }
    // Gemini's words, looked at case-blind.
    for message in [
        "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
        "INPUT TOKEN COUNT EXCEEDS THE MAXIMUM",
        "the request exceeds the context window",
        "context window exceeded for this request",
    ] {
        assert!(
            too_long(
                400,
                json!([{"error": {"code": 400, "status": "INVALID_ARGUMENT", "message": message}}])
            ),
            "{message}"
        );
    }
}

/// Only exact values say the kind, from one table per API, never parts
/// of words: `api_error` is the provider's own trouble, `rate_limit_error`
/// is busy, and the key is refused only by the exact auth codes.
#[test]
fn only_exact_values_say_the_kind() {
    let frame = |payload: &str| ProviderFault::of_frame(payload, "m");
    // api_error is an ordinary transient 500: tried again, never taken
    // for a key.
    assert_eq!(
        frame(r#"{"type":"error","error":{"type":"api_error","message":"Internal server error"}}"#),
        ProviderFault::ServerTrouble { status: 500 }
    );
    assert_eq!(
        frame(r#"{"error":{"type":"api_error","message":"Internal server error"}}"#),
        ProviderFault::ServerTrouble { status: 500 }
    );
    // overloaded_error is the provider's own trouble; rate_limit_error is
    // busy, in both envelopes.
    for (payload, wanted) in [
        (
            r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
            ProviderFault::ServerTrouble { status: 500 },
        ),
        (
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow"}}"#,
            ProviderFault::Busy {
                status: 429,
                retry_after_secs: None,
            },
        ),
        (
            r#"{"error":{"type":"rate_limit_error","message":"slow"}}"#,
            ProviderFault::Busy {
                status: 429,
                retry_after_secs: None,
            },
        ),
    ] {
        assert_eq!(frame(payload), wanted, "{payload}");
    }
    // The key is refused only by the exact auth codes.
    for code in [
        "authentication_error",
        "invalid_api_key",
        "unauthorized",
        "forbidden",
        "api_key",
        "apikey",
    ] {
        let payload = format!(r#"{{"error":{{"type":"{code}","message":"no"}}}}"#);
        assert_eq!(
            frame(&payload),
            ProviderFault::KeyRefused { status: 401 },
            "{code}"
        );
    }
    // Parts of auth words are not the key: without a status they are the
    // provider's own trouble, tried again.
    for code in ["api", "key", "token", "bearer", "auth", "api_error_key"] {
        let payload = format!(r#"{{"error":{{"type":"{code}","message":"no"}}}}"#);
        assert_eq!(
            frame(&payload),
            ProviderFault::ServerTrouble { status: 500 },
            "{code}"
        );
    }
    // Unknown without a status is the provider's own trouble: tried
    // again, never taken for a key or for spent money.
    assert_eq!(
        frame(r#"{"error":{"type":"kvetching_error","message":"down"}}"#),
        ProviderFault::ServerTrouble { status: 500 }
    );
    assert_eq!(
        frame("upstream error: kvetching down"),
        ProviderFault::ServerTrouble { status: 500 }
    );
}

/// A known code decides, then a known type; the words of the message only
/// when neither is known, however much of the request they quote.
#[test]
fn a_known_code_decides_before_the_words() {
    let fault = |status, error: Value| {
        let body = json!({"error": error}).to_string();
        ProviderFault::of(status, &body, "m-1", ErrorEnd::Whole, None)
    };
    let words = "unknown model m-1: maximum context length, content policy";
    for (code, want) in [
        (
            "unsupported_parameter",
            ProviderFault::RequestRefused { status: 400 },
        ),
        (
            "content_policy_violation",
            ProviderFault::ContentRefused { status: 400 },
        ),
        (
            "model_not_found",
            ProviderFault::ModelUnknown { status: 400 },
        ),
        (
            "context_length_exceeded",
            ProviderFault::ContextTooLong { status: 400 },
        ),
    ] {
        assert_eq!(fault(400, json!({"code": code, "message": words})), want);
        assert_eq!(fault(400, json!({"type": code, "message": words})), want);
    }
    // The code is nearer to the fault than the type.
    assert_eq!(
        fault(
            400,
            json!({"type": "api_error", "code": "model_not_found", "message": "no"})
        ),
        ProviderFault::ModelUnknown { status: 400 }
    );
    // A code that says nothing we know leaves the words.
    assert_eq!(
        fault(
            400,
            json!({"code": "invalid_request_error", "message": "unknown model m-1"})
        ),
        ProviderFault::ModelUnknown { status: 400 }
    );
}

#[test]
fn busy_sentence_uses_the_router_backoff_limit() {
    let fault = ProviderFault::of(429, "", "m", ErrorEnd::Whole, Some(99_999_999));
    assert!(fault
        .sentence_en()
        .contains(&format!("{} seconds", crate::router::MAX_BACKOFF_SECS)));
}
