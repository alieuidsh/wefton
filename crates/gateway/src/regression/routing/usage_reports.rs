use super::*;

/// FU2 streaming: a cache-only usage report on a stream is charged
/// (both estimates), never refunded to zero.
#[tokio::test]
async fn money_stream_cache_only_usage_is_charged() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens_details\":{\"cached_tokens\":100}}}\n\ndata: [DONE]\n\n";
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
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
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let expected = est + sse.len() as u64 / 3;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if budget.totals().requests == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only stream must charge both estimates: est={est} bytes={}",
        sse.len()
    );
    let totals = budget.totals();
    assert_eq!(totals.cache_read, Some(100));
    assert_eq!(totals.estimated, expected);
}

fn anthropic_single_config(addr: &std::net::SocketAddr) -> Config {
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{addr}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
    );
    toml::from_str(&text).unwrap()
}

/// Anthropic cache-only usage in a buffered answer is
/// not an input total. The input stays Unknown, so settle charges the
/// input estimate; only the cache number the provider wrote is a
/// number.
#[tokio::test]
async fn money_anthropic_cache_only_buffered_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"cache_read_input_tokens":1}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = est + reply.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (est, reply.len() as u64 / 3));
    assert_eq!(totals.cache_read, Some(1));
    assert_eq!(totals.estimated, expected);
}

/// The same cache-only usage on an error body. The
/// report still wins over the refusal, with an Unknown input.
#[tokio::test]
async fn money_anthropic_cache_only_error_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    let err = r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad"},"usage":{"cache_read_input_tokens":1}}"#;
    let stub = Stub::fixed((StatusCode::BAD_REQUEST, err)).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let expected = est + err.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only error input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 0);
    assert_eq!((totals.input, totals.output), (est, err.len() as u64 / 3));
    assert_eq!(totals.cache_read, Some(1));
}

/// The same cache-only usage on a stream. The
/// message_start report keeps its cache number with an Unknown input.
#[tokio::test]
async fn money_anthropic_cache_only_stream_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"cache_read_input_tokens\":1}}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let stub = Stub::fixed(sse).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if budget.totals().requests == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let expected = est + sse.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only stream input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.cache_read, Some(1));
    assert_eq!(totals.estimated, expected);
}

/// A valid large usage event counts even when transport splits it: 7 + 42.
#[tokio::test]
async fn money_oversized_split_usage_event_counts() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let padding = "p".repeat(1 << 20);
    let sse = format!(
        "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":7,\"output_tokens\":42}},\"padding\":\"{padding}\"}}\n\ndata: [DONE]\n\n"
    );
    assert!(sse.len() > (1 << 20), "event must exceed 1 MiB");
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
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
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if *day.net.lock().unwrap() == 49 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        *day.net.lock().unwrap(),
        49,
        "usage in the overgrown event was dropped"
    );
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (7, 42));
    assert_eq!(totals.estimated, 0);
    assert_eq!(totals.requests, 1);
}

#[tokio::test]
async fn money_malformed_oversized_usage_is_not_counted_as_a_request() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let usage = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n";
    let sse = format!("{usage}data: {}\n\ndata: [DONE]\n\n", "p".repeat(1 << 20));
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while *day.net.lock().unwrap() != 49 {
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (7, 42));
    assert_eq!(totals.requests, 0, "the malformed event is rejected");
}

/// A usage object sent before the body is cut counts where it is larger than
/// the reservation; the rest of the reservation stays, for nobody saw the end.
#[tokio::test]
async fn money_usage_before_a_cut_counts_where_it_is_larger() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let whole = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
    // The whole answer goes out; the break comes half a second later,
    // so the gateway is deterministically inside the body read.
    let cut = Stub::serve(move |_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(whole))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-body cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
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
        600,
        "the larger of each part stays"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 0);
    assert_eq!((totals.input, totals.output), (100, 500));
    assert_eq!(totals.estimated, 600);
}
