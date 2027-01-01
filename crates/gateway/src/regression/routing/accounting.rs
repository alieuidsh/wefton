use super::*;

#[tokio::test]
async fn money_openai_cached_tokens_counted() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with(r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":80}}}"#).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    assert_eq!(
        budget.totals().cache_read,
        Some(80),
        "{:?}",
        budget.totals()
    );
}

#[tokio::test]
async fn money_large_200_keeps_reported_usage() {
    use crate::budget::TurnBudget;
    let pad = "x".repeat(100_000);
    let reply = format!(
        r#"{{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{{"index":0,"message":{{"role":"assistant","content":"served"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":5000,"completion_tokens":2000}},"pad":"{pad}"}}"#
    );
    let stub = BodyStub::ok_with(Box::leak(reply.into_boxed_str())).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(1_000_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    let totals = budget.totals();
    assert_eq!(
        (totals.input, totals.output, totals.estimated),
        (5000, 2000, 0),
        "{totals:?}"
    );
}

/// Hundreds of mixed random requests over a paid and a free entry:
/// failover, real SSE, cut streams, refusals, clients going away. Both
/// stubs count their own serves, and every counted request was served by a
/// stub. The day passes its limit by one answer at most: the last request
/// before the limit is allowed only what is left, these stubs answer with 120
/// tokens whatever is allowed, and what was used is counted. Seed printed on
/// failure.
#[tokio::test]
async fn money_random_mixed_requests_never_outspend() {
    use crate::budget::TurnBudget;
    let seed: u64 = 0x5eed_2026;
    wefton_foundation::println_clean!("seed={seed}");
    let mut rng = seed;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    const SSE_USAGE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n";
    const SSE_SILENT: &str =
        "data: {\"choices\":[{\"delta\":{\"content\":\"quiet\"}}]}\n\ndata: [DONE]\n\n";
    const SSE_CUT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n";
    let paid_serves = Arc::new(Mutex::new(0u64));
    let paid_counted = paid_serves.clone();
    let paid = Stub::serve(move |call| {
        let paid_counted = paid_counted.clone();
        async move {
            match call % 7 {
                0 => (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":4,"completion_tokens":1}}"#).into_response(),
                1 => (StatusCode::TOO_MANY_REQUESTS, r#"{"error":{"message":"slow"}}"#).into_response(),
                3 => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, SSE_USAGE).into_response() }
                4 => {
                    *paid_counted.lock().unwrap() += 1;
                    // Cut in the middle: 200 headers, then the answer
                    // ends with no terminal event.
                    use axum::body::Body;
                    use futures_util::stream;
                    let chunks: Vec<Result<Bytes, std::io::Error>> =
                        vec![Ok(Bytes::from(SSE_CUT))];
                    Response::new(Body::from_stream(stream::iter(chunks)))
                }
                5 => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, SSE_SILENT).into_response() }
                6 => (StatusCode::TEMPORARY_REDIRECT, "").into_response(),
                _ => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, CHAT_OK).into_response() }
            }
        }
    }).await;
    let free_serves = Arc::new(Mutex::new(0u64));
    let free_counted = free_serves.clone();
    let free = Stub::serve(move |_| {
        let free_counted = free_counted.clone();
        async move {
            *free_counted.lock().unwrap() += 1;
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    // No rate-limit hold: every request considers the paid entry, so all
    // seven paid behaviors engage.
    cfg.server.rate_limit_fallback_secs = 0;
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(20_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut ok = 0u64;
    for i in 0..300u32 {
        let r = next();
        // Every ceiling asked (200, or the 8192 default) covers what the
        // stubs report (at most 120) and what a silent stream estimates;
        // only the last grant before the limit can be smaller.
        let payload = match r % 6 {
            0 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"stream":false})
            }
            1 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"stream":true})
            }
            2 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"stream":false})
            }
            3 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"bogus_costly_field":true})
            }
            4 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":200,"max_tokens":100000})
            }
            _ => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"a longer line of text for a bigger estimate"}],"max_tokens":200})
            }
        };
        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send();
        // Some clients go away at once: the reservation still settles
        // exactly once, from the facts it has — a cancelled request is
        // a normal end, never a leak and never twice.
        let status = if r % 7 == 0 {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(1), request).await;
            continue;
        } else {
            let resp = request.await.unwrap();
            let s = resp.status();
            let _ = resp.text().await;
            s
        };
        match status {
            StatusCode::OK => ok += 1,
            StatusCode::BAD_REQUEST | StatusCode::BAD_GATEWAY | StatusCode::FORBIDDEN => {}
            other => panic!("seed={seed} i={i} unexpected {other}"),
        }
    }
    // Let stream workers settle.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let totals = budget.totals();
    let day_net = *day.net.lock().unwrap();
    let paid_serves = *paid_serves.lock().unwrap();
    let free_serves = *free_serves.lock().unwrap();
    let serves = paid_serves + free_serves;
    assert!(serves > 0, "seed={seed} no stub served at all");
    assert!(paid_serves > 0, "seed={seed} paid entry never served");
    assert!(free_serves > 0, "seed={seed} free entry never served");
    assert!(
        day_net <= 20_000 + 120,
        "seed={seed} day over limit: {day_net} paid={paid_serves} free={free_serves}"
    );
    assert!(
        totals.requests <= ok,
        "seed={seed} counted more served than ok: {totals:?} ok={ok}"
    );
    assert!(
        ok <= serves,
        "seed={seed} more ok than stub serves: ok={ok} serves={serves}"
    );
    assert!(
        totals.requests <= serves,
        "seed={seed} counted a request no stub served: {totals:?} serves={serves}"
    );
    // The books hold paid truth plus free truth (120 a free serve); the
    // day holds paid truth plus kept estimates. Neither outspends.
    assert!(
        totals.input + totals.output <= day_net.max(0) as u64 + 120 * free_serves,
        "seed={seed} books beyond day and free: {totals:?} day={day_net} free={free_serves}"
    );
}

// ---- Streams, refusals and failover ----

/// The estimate of a silent stream counts every forwarded byte, including
/// the tail flushed at stream end.
#[tokio::test]
async fn money_silent_stream_estimate_counts_flushed_tail() {
    use crate::budget::TurnBudget;
    let mut content = "abcdefghijklmnopqrstuvwxyz0123456789".to_string();
    let mut sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    while sse.len() % 3 != 0 {
        content.push(' ');
        sse = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\ndata: [DONE]\n\n"
        );
    }
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse.clone()).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the stream's bytes");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    // Any missed tail byte shows: the length is a multiple of 3.
    assert_eq!(
        totals.output,
        sse.len() as u64 / 3,
        "flushed tail missing from the estimate: {totals:?}"
    );
    assert_eq!(totals.estimated, totals.input + totals.output);
}

/// A silent stream whose last content holds
/// an unterminated quote. The estimate still counts every forwarded
/// byte, including the tail flushed at stream end.
#[tokio::test]
async fn money_silent_stream_estimate_counts_bait_tail() {
    use crate::budget::TurnBudget;
    // A chunk with no usage in it (the scanner skips it); `[DONE]` on
    // the raw bytes still ends the stream whole, with no usage anywhere.
    // The bait keeps its quote escaped, so the chunk is valid JSON.
    let mut bait = "token = \\\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string();
    let mut sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"padpad {bait}\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    while sse.len() % 3 != 0 {
        bait.push('x');
        sse = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"padpad {bait}\"}}}}]}}\n\ndata: [DONE]\n\n"
        );
    }
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse.clone()).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the stream's bytes");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(
        totals.output,
        sse.len() as u64 / 3,
        "flushed tail missing from the estimate: {totals:?}"
    );
}

/// A usage report is charged only when it names a number. A report
/// naming no number at all is not a report: the settle looks past it
/// to the structural facts, here a complete readable 2xx, which counts
/// the estimate from the bytes received.
#[tokio::test]
async fn money_empty_usage_report_falls_back_to_estimate() {
    use crate::budget::{ReportedUsage, TurnBudget};
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    let (attempt, _, _) = budget.begin_attempt("p0", "m", 60, 40, false).unwrap();
    assert_eq!(*day.net.lock().unwrap(), 100);
    attempt.sent();
    attempt.status(200);
    attempt.answer_bytes(90);
    attempt.usage(ReportedUsage {
        input: None,
        output: None,
        cache_read: None,
        cache_write: None,
        cost: None,
    });
    attempt.complete();
    attempt.served();
    attempt.finish();
    assert_eq!(
        *day.net.lock().unwrap(),
        90,
        "an empty report must fall back to the estimate (60 + 90/3)"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (60, 30));
    assert_eq!(totals.estimated, 90);
}

// ---- Cut, unreadable and mixed answers ----

/// A cut non-streaming 200 keeps the whole reservation.
#[tokio::test]
async fn money_cut_nonstream_200_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // 200 headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // body read (an immediate break can surface at send time instead).
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"id":"c","choices":[{"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-body cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("p0/m failed with status 200: upstream p0 response body could not be read"),
        "{text}"
    );
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "cut non-streaming 200 body refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A translated 200 of invalid JSON keeps the whole reservation.
#[tokio::test]
async fn money_translated_200_invalid_json_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with("this is not json{{").await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "translated 200 invalid JSON refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A translated >64 KiB 200 that cannot be translated keeps
/// its reported usage (500 + 400 here), at any size of the body.
#[tokio::test]
async fn money_translated_large_200_untranslatable_keeps_usage() {
    use crate::budget::TurnBudget;
    let pad = "x".repeat(100_000);
    // Valid JSON with a real usage report, but no content the
    // translator accepts: an empty content array has no answer in it.
    let reply = format!(
        r#"{{"id":"m","type":"message","role":"assistant","model":"m","content":[],"stop_reason":"end_turn","usage":{{"input_tokens":500,"output_tokens":400}},"pad":"{pad}"}}"#
    );
    assert!(reply.len() > 64 * 1024);
    let stub = BodyStub::ok_with(Box::leak(reply.into_boxed_str())).await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        900,
        "translated >64KiB untranslatable 200 dropped reported usage (500+400)"
    );
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (500, 400));
    assert_eq!(totals.requests, 0);
}

/// R3 FU2: a cache-only usage report is charged (both estimates), never
/// refunded to zero.
#[tokio::test]
async fn money_reported_cache_only_refunds_reservation() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens_details":{"cached_tokens":100}}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(body_config(&stub)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = est + reply.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only report must charge both estimates: est={est} bytes={}",
        reply.len()
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.cache_read, Some(100));
    assert_eq!(totals.estimated, expected);
}

/// R3 overspend: concurrent requests over a paid and a free entry
/// against a capped day: every request is served exactly once (the
/// free entry absorbs what the paid day cannot take), the day stays
/// within the limit, and the books match what the stubs served.
#[tokio::test]
async fn money_overspend_concurrent_capped_day() {
    use crate::budget::TurnBudget;
    let paid = BodyStub::ok_with(
        r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
    )
    .await;
    let free = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n[[providers]]\nname='p1'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\ncost_per_mtok=0.0\n[virtual_models]\nroute=[{{provider='p0',model='m'}},{{provider='p1',model='m'}}]\n",
        paid.addr, free.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let day = Arc::new(CappedDay::new(200));
    let budget = Arc::new(TurnBudget::new(10_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut joins = Vec::new();
    for _ in 0..30 {
        let client = reqwest::Client::new();
        joins.push(tokio::spawn(async move {
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9}))
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    let mut ok = 0u64;
    for join in joins {
        assert_eq!(join.await.unwrap(), StatusCode::OK);
        ok += 1;
    }
    let paid_serves = paid.bodies().len() as u64;
    let free_serves = free.bodies().len() as u64;
    assert!(paid_serves > 0, "paid entry never served");
    assert!(free_serves > 0, "free entry never served");
    assert_eq!(paid_serves + free_serves, ok);
    let day_net = *day.net.lock().unwrap();
    assert_eq!(
        day_net,
        i64::try_from(paid_serves * 15).unwrap(),
        "day holds paid truth only"
    );
    assert!(day_net <= 200, "day over limit: {day_net}");
    let totals = budget.totals();
    assert_eq!(totals.requests, ok);
    assert_eq!(
        totals.input + totals.output,
        paid_serves * 15 + free_serves * 120
    );
}

// ---- Facts through the real gateway, streaming and not ----

/// A provider that names only the cost of an answer: the cost is kept, and the
/// tokens are estimated on their own.
#[tokio::test]
async fn money_a_report_with_only_a_cost_keeps_the_cost() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"cost":0.5}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(CountingDay::default())));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.cost, Some(500_000_000));
    assert_eq!(totals.output, reply.len() as u64 / 3);
    assert_eq!(totals.estimated, totals.input + totals.output);
}
