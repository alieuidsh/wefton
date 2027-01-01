use super::*;

#[tokio::test]
async fn money_nonstream_200_masks_provider_key() {
    let stub = BodyStub::ok_with(r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"echo dummy"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":2}}"#).await;
    let server = Server::new(body_config(&stub)).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked in 200 body: {body}"
    );
}

#[tokio::test]
async fn money_split_stream_masks_provider_key() {
    use axum::body::Body;
    use futures_util::stream;
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"dum",
            )),
            Ok(Bytes::from("my\"}}]}\n\ndata: [DONE]\n\n")),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked across split chunks: {body}"
    );
}

/// Ordinary code words in a stream pass through byte for byte.
/// The gateway holds keys, not patterns: `token = "..."` is the agent's
/// own work and must reach it unchanged.
#[tokio::test]
async fn money_code_words_pass_through_byte_identical() {
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"let token = \\\"abc\\\"; password = \\\"x\\\"\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"api_key = 1; secret = 2; authorization: none\"}}]}\n\ndata: [DONE]\n\n";
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the agent's own bytes");
}

/// A multi-byte character split across two chunks passes through
/// byte for byte: no per-chunk UTF-8 decoding, no replacement character.
#[tokio::test]
async fn money_split_chinese_passes_through_byte_identical() {
    use axum::body::Body;
    use futures_util::stream;
    let full =
        "data: {\"choices\":[{\"delta\":{\"content\":\"繁體中文測試\"}}]}\n\ndata: [DONE]\n\n";
    assert!(!full.contains("dummy"));
    // Cut inside the three bytes of U+9AD4 (體).
    let cut = full.find("體").unwrap() + 1;
    assert!(!full.is_char_boundary(cut));
    let (first, second) = full.as_bytes().split_at(cut);
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::copy_from_slice(first)),
            Ok(Bytes::copy_from_slice(second)),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, full, "masking corrupted split UTF-8");
}

/// A provider key split across chunks is still masked, and every
/// other byte (code words, Chinese) passes through unchanged.
#[tokio::test]
async fn money_split_key_masked_rest_identical() {
    use axum::body::Body;
    use futures_util::stream;
    let full = "data: {\"choices\":[{\"delta\":{\"content\":\"let token = \\\"abc\\\" 好 dummy 結束\"}}]}\n\ndata: [DONE]\n\n";
    let cut = full.find("dummy").unwrap() + 3;
    let (first, second) = full.as_bytes().split_at(cut);
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::copy_from_slice(first)),
            Ok(Bytes::copy_from_slice(second)),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked across split chunks: {body}"
    );
    assert_eq!(
        body,
        full.replace("dummy", "***"),
        "masking changed bytes other than the key"
    );
}
