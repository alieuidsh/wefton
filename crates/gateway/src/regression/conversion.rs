use super::*;
use crate::translate::*;
use crate::translate_stream::*;

fn data(v: Value) -> String {
    format!("data: {v}\n\n")
}
fn fragments(out: &[u8], path: &str) -> String {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|line| {
            let v: Value = serde_json::from_str(line.strip_prefix("data: ")?).ok()?;
            Some(v.pointer(path)?.as_str()?.to_owned())
        })
        .collect()
}
#[test]
fn crgateway_04_large_comment_preserves_later_events() {
    for nl in ["\n", "\r\n"] {
        let comment = format!(":{}{nl}", "a".repeat((1 << 20) - 1 - nl.len()));
        for split in [false, true] {
            let mut a = AnthropicToOpenAiStream::new(false);
            let mut o = OpenAiToAnthropicStream::new();
            let text = |s| {
                data(json!({"type":"content_block_delta","delta":{"type":"text_delta","text":s}}))
            };
            let delta = |s| data(json!({"choices":[{"delta":{"content":s}}]}));
            let mut left = a.feed(text("A").as_bytes());
            let mut right = o.feed(delta("A").as_bytes());
            let mut rest = format!("{comment}{nl}");
            if split {
                left.extend(a.feed(comment.as_bytes()));
                right.extend(o.feed(comment.as_bytes()));
                rest = nl.into();
            }
            left.extend(a.feed(format!("{rest}{}{STOP}", text("KEEP")).as_bytes()));
            right.extend(o.feed(format!("{rest}{}{DONE}", delta("KEEP")).as_bytes()));
            left.extend(a.finish());
            right.extend(o.finish());
            assert_eq!(fragments(&left, "/choices/0/delta/content"), "AKEEP");
            assert_eq!(fragments(&right, "/delta/text"), "AKEEP");
            assert_eq!((a.dropped_fields(), o.dropped_fields()), (0, 0));
            assert!(!a.saw_error() && !o.saw_error());
            assert_eq!(String::from_utf8_lossy(&left).matches("[DONE]").count(), 1);
            assert_eq!(
                String::from_utf8_lossy(&right)
                    .matches("event: message_stop")
                    .count(),
                1
            );
        }
    }
}

#[test]
fn crgateway_04_count_unknown_stream_fields() {
    let feed_split = |feed: &mut dyn FnMut(&[u8]) -> Vec<u8>, event: &str, split: bool| {
        if !split {
            return feed(event.as_bytes());
        }
        let mid = event.len() / 2;
        let mut out = feed(event.as_bytes()[..mid].as_ref());
        out.extend(feed(event.as_bytes()[mid..].as_ref()));
        out
    };
    // An OpenAI content delta with one extra member: same text, one drop.
    for split in [false, true] {
        let mut t = OpenAiToAnthropicStream::new();
        let event = data(json!({"choices":[{"delta":{"content":"hi","extra":1}}]}));
        let mut out = feed_split(&mut |c| t.feed(c), &event, split);
        out.extend(t.feed(DONE.as_bytes()));
        out.extend(t.finish());
        assert_eq!(fragments(&out, "/delta/text"), "hi", "split={split}");
        assert_eq!(t.dropped_fields(), 1, "split={split}");
    }
    // An Anthropic text delta with one extra member: same text, one drop.
    for split in [false, true] {
        let mut t = AnthropicToOpenAiStream::new(false);
        let event = data(json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":"hi","extra":1}}));
        let mut out = feed_split(&mut |c| t.feed(c), &event, split);
        out.extend(t.feed(STOP.as_bytes()));
        out.extend(t.finish());
        assert_eq!(
            fragments(&out, "/choices/0/delta/content"),
            "hi",
            "split={split}"
        );
        assert_eq!(t.dropped_fields(), 1, "split={split}");
    }
    // Tool metadata outside the schema counts once and still translates.
    let mut t = OpenAiToAnthropicStream::new();
    let event = data(json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"c1","function":{"name":"f","arguments":"{}"},"note":1}]}}]}));
    let mut out = t.feed(event.as_bytes());
    out.extend(t.feed(DONE.as_bytes()));
    out.extend(t.finish());
    assert_eq!(fragments(&out, "/content_block/id"), "c1");
    assert_eq!(t.dropped_fields(), 1);
}

#[tokio::test]
async fn crgateway_03_refusal_is_content() {
    let a=Stub::fixed(Json(json!({"choices":[{"message":{"content":null,"refusal":"declined"},"finish_reason":"content_filter"}]}))).await;
    let b = Stub::fixed(StatusCode::SERVICE_UNAVAILABLE).await;
    let server = Server::new(config(&[&a, &b])).await;
    let r = server.post("messages", false).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(b.calls().is_empty());
    let reply = r.json::<Value>().await.unwrap();
    assert_eq!(reply["stop_reason"], "refusal");
    assert_eq!(reply["content"], json!([{"type":"text","text":"declined"}]));
    assert!(
        openai_response_to_anthropic(&json!({"choices":[{"message":{"refusal":"no"}}]})).is_ok()
    );
}
#[test]
fn crgateway_03_count_all_json_drops() {
    // String and block replies agree: exactly one top-level drop, and
    // zero for the clean equivalents.
    for content in [json!("hi"), json!([{"type": "text", "text": "hi"}])] {
        let extra =
            json!({"id":"m1","type":"message","role":"assistant","content":content,"extra":1});
        assert_eq!(
            anthropic_response_to_openai(&extra).unwrap().dropped_fields,
            1,
            "content {content}"
        );
        let clean = json!({"id":"m1","type":"message","role":"assistant","content":content});
        assert_eq!(
            anthropic_response_to_openai(&clean).unwrap().dropped_fields,
            0,
            "content {content}"
        );
    }
    // An unused image detail counts exactly once.
    let history = json!({"model":"m","max_tokens":8,"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"http://127.0.0.1/x.png","detail":"high"}}]}]});
    assert_eq!(
        anthropic_request_to_openai(&history)
            .unwrap()
            .dropped_fields,
        1
    );
}

#[tokio::test]
async fn crgateway_03_count_all_json_drops_composed() {
    // One request drop (image detail) plus one response drop (top-level
    // extra) surfaces as a summed header of two on the translated reply.
    let stub = Stub::fixed(Json(
        json!({"id":"m1","type":"message","role":"assistant","model":"m",
        "content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn",
        "usage":{"input_tokens":1,"output_tokens":1},"extra":1}),
    ))
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let res = server
        .req(Method::POST, "chat/completions")
        .json(&json!({"model":"route",
            "messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"http://127.0.0.1/x.png","detail":"high"}}]}],
            "max_tokens":9}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["x-wefton-dropped-fields"], "2");
}

#[tokio::test]
async fn crgateway_03_no_fabricated_text() {
    let a = Stub::fixed(Json(json!({"type":"message","content":[{"type":"text"}]}))).await;
    let b = Stub::fixed(Json(json!({"choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"ok":"from-b"}))).await;
    let mut cfg = config(&[&a, &b]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    assert!(drain(server.post(CHAT, false)).await.contains("from-b"));
    for part in [
        json!({"type":"text"}),
        json!({"type":"unknown"}),
        json!({"type":"text","text":""}),
    ] {
        assert!(anthropic_response_to_openai(&json!({"content":[part]})).is_err());
        assert!(
            openai_response_to_anthropic(&json!({"choices":[{"message":{"content":[part]}}]}))
                .is_err()
        );
    }
}
