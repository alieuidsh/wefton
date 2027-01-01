use super::*;

/// Forty hostile error bodies and streams: malformed JSON, nested JSON, long
/// type/code, control and bidi characters, links, account names, keys. NOT ONE
/// of their words of more than 5 letters appears at any receiver: the client
/// answer, the request log, or the replaced stream. What a receiver may say
/// comes only from our own rendered vocabulary.
#[tokio::test]
async fn route_hostile_error_bodies_and_streams_pass_no_word() {
    use crate::provider_error::ProviderFault;
    use std::collections::HashSet;
    // Every fault we render, in every shape a receiver may carry.
    let faults = [
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: None,
        },
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: Some(120),
        },
        ProviderFault::UsedUp { status: 429 },
        ProviderFault::KeyRefused { status: 401 },
        ProviderFault::ModelUnknown { status: 404 },
        ProviderFault::ContextTooLong { status: 400 },
        ProviderFault::ContentRefused { status: 400 },
        ProviderFault::RequestRefused { status: 400 },
        ProviderFault::ServerTrouble { status: 500 },
        ProviderFault::Unreadable { status: 502 },
    ];
    let mut ours: Vec<String> = faults
        .iter()
        .flat_map(|fault| {
            [
                fault.openai().to_string(),
                fault.anthropic().to_string(),
                fault.sentence_en(),
                fault.sentence_zh().to_owned(),
            ]
        })
        .collect();
    // The stream worker's own static log words, never provider text.
    ours.push("stream failed".to_owned());
    ours.push("downstream went away".to_owned());
    let sentences: HashSet<String> = faults.iter().map(|fault| fault.sentence_en()).collect();
    let forms: HashSet<String> = faults
        .iter()
        .map(|fault| fault.openai().to_string())
        .collect();
    let words_over_5 = |text: &str| {
        text.split(|c: char| !c.is_ascii_alphabetic())
            .filter(|word| word.len() > 5)
            .map(str::to_lowercase)
            .collect::<HashSet<_>>()
    };
    let allowed: HashSet<String> = ours.iter().flat_map(|text| words_over_5(text)).collect();
    // Forty hostile bodies. `streamable` ones are valid error events and also
    // run as a direct stream frame; the rest only as an HTTP refusal.
    let long_type = "z".repeat(4000);
    let long_code = "q".repeat(4000);
    let bodies: Vec<(String, bool)> = vec![
        // Malformed JSON.
        (
            r#"{"error":{"code":400,"message":"{\"user_id\":\"user_zirconium\"}"#.to_owned(),
            false,
        ),
        (
            r#"{"error": {"message": 'single quoted zirconium'}}"#.to_owned(),
            false,
        ),
        (
            r#"{"error":{"message":"zirconium trailing",}}"#.to_owned(),
            false,
        ),
        (
            r#"{"error":{"message":NaN,"user":"zirconium"}}"#.to_owned(),
            false,
        ),
        // Not an error shape at all.
        (r#"{"user_id":"user_zirconium_account"}"#.to_owned(), false),
        (
            "\u{feff}".to_owned() + r#"{"error":{"message":"zirconium bom"}}"#,
            false,
        ),
        // Nested JSON in the message.
        (
            r#"{"error":{"message":{"nested":{"deep":"zirconium"}}}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":[{"msg":"zirconium first"},{"msg":"kvetching second"}]}}"#
                .to_owned(),
            true,
        ),
        // Long type and code.
        (
            format!(r#"{{"error":{{"message":"wobblefix","type":"{long_type}"}}}}"#),
            true,
        ),
        (
            format!(r#"{{"error":{{"message":"quuxhorn","code":"{long_code}"}}}}"#),
            true,
        ),
        // Literal control characters (invalid JSON on the wire).
        (
            "{\"error\":{\"message\":\"zirconium\u{1b}[31mred\u{1b}[0m\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"zirconium\u{7}bell\u{0}null\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"zirconium\u{7f}del\"}}".to_owned(),
            true,
        ),
        // Bidi characters.
        (
            "{\"error\":{\"message\":\"quuxhorn\u{2028}para\u{2029}sep\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"blargonaut\u{202e}rtl\"}}".to_owned(),
            true,
        ),
        // Links and addresses.
        (
            r#"{"error":{"message":"see https://kvetching.test/zirconium?token=wobblefix"}}"#
                .to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"mail wobblefix@kvetching.test about zirconium"}}"#.to_owned(),
            true,
        ),
        // Account names, org ids, keys.
        (
            r#"{"error":{"message":"user_zirconium_account failed"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"org_quuxhorn_99 overspent on zirconium"}}"#.to_owned(),
            true,
        ),
        (
            concat!(
                r#"{"error":{"message":"key "#,
                "s",
                "k-",
                "0123456789abcdefghijklmnop",
                r#" rejected"}}"#
            )
            .to_owned(),
            true,
        ),
        // Hostile fields beside the message.
        (
            r#"{"error":{"message":"bad","param":"zirconium_param"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"bad","type":"zirconium_error"}}"#.to_owned(),
            true,
        ),
        // Not JSON.
        (
            "<html><body>zirconium bad gateway</body></html>".to_owned(),
            false,
        ),
        ("\u{feff}<html>zirconium</html>".to_owned(), false),
        ("zirconium plain refusal without json".to_owned(), false),
        // Empty and wrong-typed messages.
        (
            r#"{"error":{"message":"","code":"zirconium_empty"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":42,"code":400},"zirconium_note":1}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":null,"Detail":"zirconium detail"}}"#.to_owned(),
            true,
        ),
        // The request quoted beside and inside the message.
        (
            r#"{"error":{"message":"ok","request":"zirconium quoted request"}}"#.to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"said \\\"zirconium quoted\\\" loudly\"}}".to_owned(),
            true,
        ),
        // Other error shapes.
        (r#"{"error":"zirconium string error"}"#.to_owned(), true),
        (
            r#"{"type":"error","error":{"type":"kvetching_error","message":"zirconium down"}}"#
                .to_owned(),
            true,
        ),
        // Escaped whitespace in the message.
        (
            "{\"error\":{\"message\":\"line one\\nline zirconium two\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"tab\\there zirconium\"}}".to_owned(),
            true,
        ),
        // Look-alike letters, duplicate and capitalized keys.
        (
            r#"{"error":{"message":"fancy letters"},"code":"wobblefix"}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"duplicate","message":"zirconium wins"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"Error":{"Message":"zirconium capitalized"}}"#.to_owned(),
            false,
        ),
        // Signals that still classify, without copying a word.
        (
            r#"{"error":{"message":"model 'tiny-zirconium' not found"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"maximum context length zirconium exceeded"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"slow","code":"insufficient_quota_zirconium"}}"#.to_owned(),
            false,
        ),
    ];
    assert_eq!(bodies.len(), 40, "forty hostile bodies");
    for (at, (body, streamable)) in bodies.iter().enumerate() {
        let markers: HashSet<String> = words_over_5(body).difference(&allowed).cloned().collect();
        assert!(!markers.is_empty(), "row {at} needs its own marker");
        // As an HTTP refusal: the answer is one of our forms or names one of
        // our sentences, and no marker reaches the client or the log.
        let stub = Stub::fixed((StatusCode::BAD_REQUEST, body.clone())).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        let logged = server.state().request_log.last_error().unwrap_or_default();
        if status == StatusCode::BAD_REQUEST {
            assert!(forms.contains(&text), "row {at}: not our form: {text}");
        } else {
            assert!(
                sentences.iter().any(|sentence| text.contains(sentence)),
                "row {at}: no sentence of ours: {text}"
            );
        }
        assert!(text.len() < 4096, "row {at}: too long: {}", text.len());
        for out in [&text, &logged] {
            for marker in &markers {
                assert!(!out.contains(marker), "row {at}: {marker} got out: {out}");
            }
            assert!(
                out.chars().all(|c| !c.is_control()
                    && !matches!(
                        c,
                        '\u{2028}' | '\u{2029}' | '\u{202e}' | '\u{2066}'..='\u{2069}'
                    )),
                "row {at}: control or bidi characters got out: {out:?}"
            );
        }
        // As a direct stream frame: replaced by our frame, then the end.
        if *streamable {
            let frame: String = body
                .split('\n')
                .map(|line| format!("data: {line}\n"))
                .collect::<String>()
                + "\n";
            let stub = Stub::fixed(frame).await;
            let server = Server::new(config(&[&stub])).await;
            let text = drain(server.post("chat/completions", true)).await;
            let fault = ProviderFault::of_frame(body, "m");
            assert_eq!(
                text,
                format!("data: {}\n\n", fault.openai()),
                "row {at}: not our frame"
            );
            let logged = server.state().request_log.last_error().unwrap_or_default();
            for out in [&text, &logged] {
                for marker in &markers {
                    assert!(!out.contains(marker), "row {at}: {marker} got out: {out}");
                }
            }
        }
    }
}

/// An error that goes to the agent carries only the fault's sentence,
/// whether it is passed back or named at the end of the route.
#[tokio::test]
async fn the_account_in_a_providers_error_never_reaches_the_agent() {
    let refused = r#"{"error":{"message":"bad field","code":400,"metadata":{"user":"user_made_up"}},"user_id":"user_made_up"}"#;
    let wordless = r#"{"user_id":"user_made_up"}"#;
    for (status, body, wanted, said) in [
        (
            400,
            refused,
            400,
            "the provider refused the request: change the request and ask again",
        ),
        (
            400,
            NO_SUCH_MODEL,
            502,
            "the provider has no such model: fix the model name, then ask again",
        ),
        (
            500,
            wordless,
            502,
            "the provider had an internal server error; ask again later",
        ),
        (
            400,
            wordless,
            400,
            "the provider refused the request: change the request and ask again",
        ),
    ] {
        let stub = Stub::fixed((StatusCode::from_u16(status).unwrap(), body)).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status().as_u16(), wanted, "{body}");
        let text = response.text().await.unwrap();
        assert!(text.contains(said), "{text}");
        assert!(!text.contains("user_made_up"), "{text}");
    }
}

/// A key at every place around the cut of a long text, split over two fields,
/// or cut by the end of the body: no piece of it of 8 characters goes on.
#[tokio::test]
async fn no_piece_of_a_key_is_passed_on_wherever_the_text_is_cut() {
    const KEY: &str = "made-up-secret-0123456789";
    let bodies: Vec<String> = (3_990 - KEY.len()..=4_010)
        .map(|at| format!("{}{KEY} and more", "x".repeat(at)))
        .map(|text| serde_json::json!({"error": {"message": text, "type": text}}).to_string())
        .chain((1..KEY.len()).flat_map(|at| {
            let (head, tail) = KEY.split_at(at);
            [
                serde_json::json!({"error": {"message": format!("your key {head}"), "type": tail}})
                    .to_string(),
                format!("{{\"error\":{{\"message\":\"your key {head}"),
            ]
        }))
        .collect();
    let count = bodies.len();
    // Passed on as they are, then as one entry's failure in the relay's words.
    for status in [StatusCode::BAD_REQUEST, StatusCode::INTERNAL_SERVER_ERROR] {
        let bodies = bodies.clone();
        let stub = Stub::serve(move |call| {
            std::future::ready((status, bodies[call - 1].clone()).into_response())
        })
        .await;
        let mut one = config(&[&stub]);
        one.providers[0].api_key = KEY.to_owned().into();
        one.server.circuit_failure_threshold = u32::MAX;
        let server = Server::new(one).await;
        for at in 0..count {
            let response = server.post("chat/completions", false).send().await.unwrap();
            let body = response.text().await.unwrap();
            assert!(body.contains("error"), "{status} body {at}: {body}");
            for piece in KEY.as_bytes().windows(8) {
                let piece = std::str::from_utf8(piece).unwrap();
                assert!(
                    !body.contains(piece),
                    "{status} body {at}: {piece} in {body}"
                );
            }
        }
    }
}

/// A key a provider puts into its headers never reaches the client: `x-*`
/// headers and content-type parameters are dropped.
#[tokio::test]
async fn route_a_key_in_a_response_header_is_masked() {
    let echo = Stub::serve(|_| {
        let mut response = (StatusCode::OK, CHAT_OK).into_response();
        response
            .headers_mut()
            .insert("x-echo", "it was a-key-to-be-masked!".parse().unwrap());
        response.headers_mut().insert(
            "content-type",
            "text/plain; key=a-key-to-be-masked".parse().unwrap(),
        );
        std::future::ready(response)
    })
    .await;
    let mut cfg = config(&[&echo]);
    cfg.providers[0].api_key = "a-key-to-be-masked".to_owned().into();
    let server = Server::new(cfg).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert!(!response.headers().contains_key("x-echo"));
    assert_eq!(response.headers()["content-type"], "text/plain");
}

#[tokio::test]
async fn route_numeric_headers_do_not_reveal_a_numeric_key() {
    let stub = Stub::serve(|_| async {
        let mut response = (StatusCode::OK, CHAT_OK).into_response();
        response
            .headers_mut()
            .insert("ratelimit-limit", "1987654321".parse().unwrap());
        response
            .headers_mut()
            .insert("ratelimit-remaining", "7".parse().unwrap());
        response
    })
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api_key = "987654321".to_owned().into();
    let server = Server::new(cfg).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert!(!response.headers().contains_key("ratelimit-limit"));
    assert_eq!(response.headers()["ratelimit-remaining"], "7");
}
