use super::*;

#[tokio::test]
async fn money_multi_field_output_fields_all_capped() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":1,"max_tokens":100000}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    // One number, in the one field the format has: the smallest alias
    // the agent named (1), capped, and no other alias is sent.
    assert_eq!(sent["max_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_completion_tokens").is_none(), "{seen:?}");
    assert!(sent.get("max_output_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_anthropic_402_fails_over() {
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let spent = Stub::fixed((
        StatusCode::PAYMENT_REQUIRED,
        r#"{"type":"error","error":{"type":"api_error","message":"quota spent"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, anthropic_ok)).await;
    let mut text = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n",
    );
    for (i, stub) in [&spent, &good].iter().enumerate() {
        text.push_str(&format!(
            "[[providers]]\nname='p{i}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n",
            stub.addr
        ));
    }
    text.push_str(
        "[virtual_models]\nroute=[{provider='p0',model='m'},{provider='p1',model='m'}]\n",
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&serde_json::json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "402 passed through without failover"
    );
    assert_eq!(good.calls().len(), 1);
}

#[tokio::test]
async fn money_silent_200_counts_estimated_not_refunded() {
    use crate::budget::TurnBudget;
    let silent = Stub::fixed((StatusCode::OK, r#"{"id":"c","choices":[],"usage":{}}"#)).await;
    let server = Server::new(config(&[&silent])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("choices"), "{body}");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1, "silent whole answer must count once");
    assert!(
        totals.input > 0,
        "estimated input must be counted, got {totals:?}"
    );
}

#[tokio::test]
async fn money_unauth_request_gets_401_and_does_not_trip_limit() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&stub]);
    cfg.server.api_keys = vec!["secret-token".to_string().into()];
    let server = Server::new(cfg).await;
    let budget = Arc::new(TurnBudget::new(5, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello hello hello"}],"max_tokens":100000}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        budget.limit_reached().is_none(),
        "unauth request tripped the limit"
    );
    assert_eq!(stub.calls().len(), 0);
}

#[tokio::test]
async fn money_unknown_costly_field_refused_by_name() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"background":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.unwrap();
    assert!(text.contains("background"), "{text}");
    assert_eq!(stub.bodies().len(), 0);
}

#[tokio::test]
async fn money_get_state_endpoint_closed_under_limit() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::GET, "responses/some-id")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "GET state endpoint stayed open under a limit"
    );
    assert_eq!(stub.calls().len(), 0);
}

/// A model known to cost nothing (`cost_per_mtok = 0`) has no limit of
/// wefton: even with a tiny turn limit it serves, and the books record
/// what it used without charging the turn or the day.
#[tokio::test]
async fn money_free_model_has_no_wefton_limit() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\ncost_per_mtok=0.0\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(5, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert!(budget.limit_reached().is_none());
    assert_eq!(*day.net.lock().unwrap(), 0, "a free model charged the day");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (100, 20));
}

/// A few dozen requests at once, some of them trying to spend past the
/// limit with shadow output fields: what the provider counted (its own
/// report, 15 a request) is never more than what the books say, and
/// the day never goes over the limit.
#[tokio::test]
async fn money_many_requests_never_outspend_the_books() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with(
        r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
    )
    .await;
    let server = Server::new(body_config(&stub)).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(1_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut joins = Vec::new();
    for i in 0..60u32 {
        let client = reqwest::Client::new();
        let shadow = i % 3 == 0;
        joins.push(tokio::spawn(async move {
            let payload = if shadow {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":1,"max_tokens":100000})
            } else {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9})
            };
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .json(&payload)
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    let mut served = 0u64;
    let mut refused = 0u64;
    for join in joins {
        match join.await.unwrap() {
            StatusCode::OK => served += 1,
            StatusCode::FORBIDDEN => refused += 1,
            other => panic!("unexpected status {other}"),
        }
    }
    assert!(
        served > 0 && refused > 0,
        "served={served} refused={refused}"
    );
    // The stub never saw an uncapped output field.
    for body in stub.bodies() {
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(sent["max_tokens"].as_u64().unwrap() <= 100, "{body}");
    }
    // The provider counted 15 a served request; the books say the same,
    // and the day stayed within the limit: admissions reserve the
    // estimate plus the capped ceiling, so a provider that reports at
    // or under what was reserved can never push the books past it.
    let totals = budget.totals();
    assert_eq!(totals.requests, served);
    assert_eq!(totals.input + totals.output, served * 15);
    let day_net = *day.net.lock().unwrap();
    assert_eq!(day_net, i64::try_from(served * 15).unwrap());
    assert!(day_net <= 1_000, "day went to {day_net}");
}

/// One configuration type, one spelling: writing the compat flag with
/// the other spelling is refused as an unknown key, never ignored.
#[test]
fn money_config_unknown_compat_key_is_refused_not_ignored() {
    let text = "[server]\nhost='127.0.0.1'\nport=0\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n[providers.compat]\nsupportsStore=false\n[virtual_models]\nroute=[{provider='p0',model='m'}]\n";
    assert!(toml::from_str::<Config>(text).is_err());
    let text = text.replace("supportsStore", "supports_store");
    let cfg: Config = toml::from_str(&text).unwrap();
    assert_eq!(
        cfg.providers[0]
            .compat
            .as_ref()
            .and_then(|c| c.supports_store),
        Some(false)
    );
}

// ---- What the limits must hold against ----

#[tokio::test]
async fn money_cross_field_chat_is_capped_in_one_field() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_output_tokens":1}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["max_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_output_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_translated_anthropic_does_not_inject_over_limit() {
    use crate::budget::TurnBudget;
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let stub = BodyStub::ok_with(anthropic_ok).await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(50, Arc::new(OpenDay))));
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_output_tokens":1}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(
        sent["max_tokens"].as_u64().unwrap(),
        1,
        "translated anthropic over limit: {seen:?}"
    );
}

#[tokio::test]
async fn money_responses_cross_field_is_capped() {
    use crate::budget::TurnBudget;
    // A response object: a 200 that is no answer of the route's API
    // becomes our fault instead of passing through.
    let stub = BodyStub::ok_with(RESPONSES_OK).await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route","input":"hi","max_tokens":1}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["max_output_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_mixed_paid_then_free_keeps_paid_tokens() {
    use crate::budget::TurnBudget;
    let paid = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":400,"completion_tokens":100}}"#,
    ))
    .await;
    let free = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(
        *day.net.lock().unwrap(),
        500,
        "paid attempt was refunded by the free success"
    );
    assert_eq!(budget.totals().requests, 1);
}

#[tokio::test]
async fn money_allowlist_refuses_hosted_tools_and_fields() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    for payload in [
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"web_search_options":{}}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"tools":[{"type":"web_search_20250305","name":"web_search"}]}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"n":2}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"stream":true,"stream_options":null}),
    ] {
        let response = server
            .req(Method::POST, "chat/completions")
            .json(&payload)
            .send()
            .await
            .unwrap();
        let stream_case = payload.get("stream").is_some();
        if stream_case {
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "stream_options null must still ask for usage"
            );
        } else {
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{payload}");
            let text = response.text().await.unwrap();
            assert!(
                text.contains("not allowed")
                    || text.contains("不允許")
                    || text.contains("must be 1"),
                "{text}"
            );
        }
    }
    // Only the stream case reached the provider, asking for usage.
    let seen = stub.bodies();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["stream_options"]["include_usage"], true, "{seen:?}");
}

#[tokio::test]
async fn money_stream_without_sse_content_type_still_counts() {
    use crate::budget::TurnBudget;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n";
    let stub = Stub::fixed(sse).await; // String reply: text/plain, not event-stream
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert!(body.contains("hi"), "{body}");
    let totals = budget.totals();
    assert_eq!(
        totals.requests, 1,
        "stream without SSE content-type dropped usage: {totals:?}"
    );
    assert_eq!((totals.input, totals.output), (10, 5));
}

#[tokio::test]
async fn money_order_auth_before_guard_and_size() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&stub]);
    cfg.server.api_keys = vec!["secret-token".to_string().into()];
    let server = Server::new(cfg).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::GET, "responses/some-id")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().contains_key("x-request-id"));
    let big = "x".repeat(3 * 1024 * 1024);
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":big}],"max_tokens":9}))
        .send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "oversized unauth must be 401, not 413"
    );
}

/// Nonsense values are refused in both languages: a zero output
/// limit, a non-bool stream flag, a non-string tool type.
#[test]
fn money_typed_requests_refuse_nonsense_values() {
    use crate::budget::{RequestKind, TypedRequest};
    let chat = |v: serde_json::Value| TypedRequest::parse(RequestKind::Chat, &v);
    let err = chat(serde_json::json!({"model":"m","messages":[],"max_tokens":0})).unwrap_err();
    assert!(
        err.contains("at least 1") && err.contains("至少為 1"),
        "{err}"
    );
    let err = chat(serde_json::json!({"model":"m","messages":[],"max_tokens":9,"stream":"yes"}))
        .unwrap_err();
    assert!(
        err.contains("true or false") && err.contains("true 或 false"),
        "{err}"
    );
    let err = TypedRequest::parse(
        RequestKind::Messages,
        &serde_json::json!({"model":"m","messages":[],"max_tokens":9,"tools":[{"type":42,"name":"t"}]}),
    )
    .unwrap_err();
    assert!(err.contains("not allowed"), "{err}");
    // Sane values still parse, including a typeless named custom tool.
    assert!(
        chat(serde_json::json!({"model":"m","messages":[],"max_tokens":9,"stream":true})).is_ok()
    );
    assert!(TypedRequest::parse(
        RequestKind::Messages,
        &serde_json::json!({"model":"m","messages":[],"max_tokens":9,"tools":[{"name":"t"}]}),
    )
    .is_ok());
}
