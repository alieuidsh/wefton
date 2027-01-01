use super::*;

/// A client gone while the provider has not answered: nobody knows what the
/// provider did, so the whole reservation stays.
#[tokio::test]
async fn money_client_abort_on_a_slow_upstream_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow =
        Stub::serve(move |_| gated(seen.clone(), hold.clone(), (StatusCode::OK, CHAT_OK))).await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":9});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    // The stub has the request: the send went out, no status is back.
    wait(&arrived).await;
    task.abort();
    // The cancel settles the attempt, and the day keeps all it reserved.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if budget.open_attempts() == 0 {
            assert_eq!(*day.net.lock().unwrap(), i64::try_from(est + 9).unwrap());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "client abort never settled: day_net={}",
            *day.net.lock().unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(budget.totals().requests, 0);
    assert!(budget.limit_reached().is_none());
    assert_eq!(slow.calls().len(), 1);
}

/// A streaming 200 cut mid-body keeps the whole reservation.
#[tokio::test]
async fn money_stream_cut_mid_body_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Headers and a first chunk go out; the break comes half a second
    // later, so the gateway is deterministically mid-stream.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-stream cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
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
    assert!(response.text().await.is_err());
    // The worker settles right after the transport error; the day never
    // falls below the whole reservation.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "cut stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A client gone in the middle of a stream keeps the whole reservation.
#[tokio::test]
async fn money_client_gone_mid_stream_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow = Stub::serve(move |_| {
        let (seen, hold) = (seen.clone(), hold.clone());
        async move {
            seen.notify_one();
            let first = Ok::<_, std::io::Error>(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello there\"}}]}\n\n",
            ));
            let rest = async move {
                tokio::time::timeout(std::time::Duration::from_secs(30), hold.notified())
                    .await
                    .ok();
                Ok::<_, std::io::Error>(Bytes::from("data: [DONE]\n\n"))
            };
            Response::new(Body::from_stream(
                stream::iter(vec![first]).chain(stream::once(rest)),
            ))
        }
    })
    .await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let response = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // The first chunk arrives, then the client goes away mid-stream.
    let mut body = response.bytes_stream();
    assert!(body.next().await.is_some());
    drop(body);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "abandoned stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A client gone in the middle of a whole body keeps the whole
/// reservation: the 200 headers arrived but the body never ended.
#[tokio::test]
async fn money_client_gone_mid_body_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow = Stub::serve(move |_| {
        let (seen, hold) = (seen.clone(), hold.clone());
        async move {
            seen.notify_one();
            let first = Ok::<_, std::io::Error>(Bytes::from(r#"{"id":"c","choices":["#));
            let rest = async move {
                tokio::time::timeout(std::time::Duration::from_secs(30), hold.notified())
                    .await
                    .ok();
                Ok::<_, std::io::Error>(Bytes::from(r#"]}"#))
            };
            Response::new(Body::from_stream(
                stream::iter(vec![first]).chain(stream::once(rest)),
            ))
        }
    })
    .await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    // The stub is mid-body: headers went out, the body never ends.
    wait(&arrived).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    task.abort();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "abandoned body refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// FU1 streaming: a client gone while the provider has not answered
/// keeps the whole reservation, stream or not.
#[tokio::test]
async fn money_stream_client_gone_before_answer_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow =
        Stub::serve(move |_| gated(seen.clone(), hold.clone(), (StatusCode::OK, CHAT_OK))).await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":9,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    wait(&arrived).await;
    task.abort();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if budget.open_attempts() == 0 {
            assert_eq!(*day.net.lock().unwrap(), i64::try_from(est + 9).unwrap());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "client abort never settled: day_net={}",
            *day.net.lock().unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(budget.totals().requests, 0);
}

/// A stream that names a part of its usage and then breaks off: a part is no
/// whole report, so all that was reserved stays, marked estimated.
#[tokio::test]
async fn money_a_cut_stream_with_a_part_of_its_usage_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    let cut = Stub::serve(|_| {
        let start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":12}}\n\n";
        let cut = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            Err(std::io::Error::other("cut"))
        };
        let start = futures_util::stream::iter(vec![Ok(Bytes::from(start))]);
        let body = futures_util::StreamExt::chain(start, futures_util::stream::once(cut));
        std::future::ready(Response::new(Body::from_stream(body)))
    })
    .await;
    let mut cfg = config(&[&cut]);
    cfg.providers[0].api = crate::config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let sent = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await;
    if let Ok(response) = sent {
        let _ = response.bytes().await;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while budget.open_attempts() > 0 || cut.calls().is_empty() {
        assert!(std::time::Instant::now() < deadline, "never settled");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let totals = budget.totals();
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    assert_eq!((totals.input, totals.output), (est, 500));
    assert_eq!(totals.estimated, est + 500);
    assert_eq!(*day.net.lock().unwrap(), 531);
}

/// A cut 500 error body is no whole answer: the whole reservation stays.
#[tokio::test]
async fn money_error_body_cut_500_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Error headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // error-body read.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"error":{"message":"bo"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-error cut"))
        });
        let mut res = Response::new(Body::from_stream(first.chain(cut)));
        *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        std::future::ready(res)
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
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "a cut 500 body must keep the whole reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// Nor is a cut 400 error body: the whole reservation stays, and the
/// refusal still passes through.
#[tokio::test]
async fn money_error_body_cut_400_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Error headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // error-body read.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"error":{"message":"ba"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-error cut"))
        });
        let mut res = Response::new(Body::from_stream(first.chain(cut)));
        *res.status_mut() = StatusCode::BAD_REQUEST;
        std::future::ready(res)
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
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "a cut 400 body must keep the whole reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A translated stream of more than 64 KiB that never ends properly
/// keeps the whole reservation: no terminal event, no reading.
#[tokio::test]
async fn money_translated_stream_unreadable_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    // Anthropic-shaped deltas, padded past 64 KiB, ending cleanly but
    // with no message_stop: the translator signals an error, never a
    // completion.
    let mut sse = String::from(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"m\"}}\n\n",
    );
    while sse.len() <= 64 * 1024 {
        sse.push_str("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"padpadpadpadpadpadpadpad\"}}\n\n");
    }
    let bytes = Bytes::from(sse);
    let stub = Stub::serve(move |_| {
        let bytes = bytes.clone();
        std::future::ready(Response::new(Body::from(bytes)))
    })
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = crate::config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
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
    let text = response.text().await.unwrap();
    assert!(text.contains("message_stop"), "{text}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "unreadable translated stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A same-format 200 whose body is not the JSON it
/// claims (`x`) is unreadable: the whole reservation stays. The body
/// still passes through untouched (CR-GATEWAY pins pass-through), but
/// it is never estimated and never counts a request.
#[tokio::test]
async fn money_same_format_invalid_json_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    // A 200 that is no answer of the route's API is a refusal with the
    // body's own fault: it fails over (502 with one entry), never through.
    let stub = BodyStub::ok_with("x").await;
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
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response
        .text()
        .await
        .unwrap()
        .contains("internal server error"));
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "same-format invalid 200 refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A 200 with an empty body fails over and keeps the
/// whole reservation, never the input estimate from zero bytes.
#[tokio::test]
async fn money_empty_200_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with("").await;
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
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("returned an empty body"), "{text}");
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "empty 200 counted an estimate from zero bytes: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// An explicitly empty 200 stream fails over and
/// keeps the whole reservation; it lacks its terminal event.
#[tokio::test]
async fn money_empty_stream_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed("").await;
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
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "empty stream counted an estimate from zero bytes: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}
