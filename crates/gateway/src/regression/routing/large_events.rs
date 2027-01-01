use super::*;

#[tokio::test]
async fn routebig_gateway_provider_error_choice_reaches_client() {
    let stub =
        Stub::fixed("data: {\"choices\":[{\"error\":{\"message\":\"provider's own words\"}}]}\n\n")
            .await;
    let server = Server::new(config(&[&stub])).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(!text.contains("provider's own words"), "{text:?}");
    assert!(text.contains("the provider"), "{text:?}");
    assert!(text.contains("error"), "{text:?}");
    assert!(!text.contains("choices"), "{text:?}");
}

#[tokio::test]
async fn routebig_gateway_provider_error_closes_upstream() {
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Closed(std::sync::Arc<AtomicBool>);
    impl Drop for Closed {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let closed = std::sync::Arc::new(AtomicBool::new(false));
    let signal = closed.clone();
    let stub = Stub::serve(move |_| {
        let guard = Closed(signal.clone());
        async move {
            let frame = Ok::<_, axum::Error>(Bytes::from_static(
                b"data: {\"choices\":[{\"error\":{\"message\":\"provider failed\"}}]}\n\n",
            ));
            let stream = futures_util::stream::iter([frame])
                .chain(futures_util::stream::pending())
                .map(move |item| {
                    let _ = &guard;
                    item
                });
            Response::new(Body::from_stream(stream))
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let text = tokio::time::timeout(
        Duration::from_secs(5),
        drain(server.post("chat/completions", true)),
    )
    .await
    .expect("gateway left the faulted stream open");
    assert!(!text.contains("provider failed"), "{text:?}");
    assert!(text.contains("the provider"), "{text:?}");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !closed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("upstream was not closed");
}

#[tokio::test]
async fn routebig_gateway_live_large_events_release_room() {
    use futures_util::StreamExt;
    let wire = format!(
        "data: {{\"choices\":[{{}}],\"padding\":\"{}\"}}\n\n",
        "x".repeat((16 << 20) - 128)
    );
    let expected = wire.len();
    let wire = Bytes::from(wire);
    let stub = Stub::serve(move |_| {
        let wire = wire.clone();
        async move {
            let stream = futures_util::stream::iter([Ok::<_, axum::Error>(wire)])
                .chain(futures_util::stream::pending());
            Response::new(Body::from_stream(stream))
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let response = server.post("chat/completions", true).send().await.unwrap();
        let mut body = response.bytes_stream();
        let mut received = 0;
        tokio::time::timeout(Duration::from_secs(60), async {
            while received < expected - 4096 {
                let chunk = body
                    .next()
                    .await
                    .expect("stream ended")
                    .expect("stream read");
                assert!(!chunk
                    .windows(b"gateway_busy".len())
                    .any(|w| w == b"gateway_busy"));
                received += chunk.len();
            }
        })
        .await
        .expect("large event was not forwarded");
        held.push(body);
    }
}

#[tokio::test]
async fn routebig_gateway_oversized_event_faults() {
    let mut wire = b"data: ".to_vec();
    wire.resize(17 << 20, b'x');
    wire.extend_from_slice(b"\n\ndata: [DONE]\n\n");
    let stub = Stub::fixed(String::from_utf8(wire).unwrap()).await;
    let server = Server::new(config(&[&stub])).await;
    let text = tokio::time::timeout(Duration::from_secs(30), async {
        server
            .req(Method::POST, "responses")
            .json(&json!({"model":"route","input":"hi","stream":true}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    })
    .await
    .expect("oversized stream did not end");
    assert!(text.contains("event_too_large"), "{text:?}");
    assert!(!text.contains("[DONE]"), "{text:?}");
}

#[tokio::test]
async fn routebig_responses_gateway_large_event_passes() {
    let wire = format!(
        "data: {{\"type\":\"response.completed\",\"response\":{{\"text\":\"{}\"}}}}\n\n",
        "x".repeat(2 * 1024 * 1024)
    );
    let stub = Stub::fixed(wire.clone()).await;
    let server = Server::new(config(&[&stub])).await;
    let text = server
        .req(Method::POST, "responses")
        .json(&json!({"model":"route","input":"hi","stream":true}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text == wire, "large response event was not forwarded whole");
}
