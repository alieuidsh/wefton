//! ACCEPTANCE:
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use wefton::app_entry::gateway_host::{GatewayHost, LaunchedGateway};

// Keep the acceptance case names stable across the two groups.
include!("acc_gw_translate_failover/upstream.rs");
include!("acc_gw_translate_failover/translation.rs");

#[test]
fn failover_tries_the_same_source_before_any_other_source() {
    // Source "a" has two upstreams (models m1, m2); the first 503s.
    let responder_a: Responder = Arc::new(|_, body| {
        let sent: serde_json::Value = serde_json::from_slice(body).unwrap();
        if sent["model"] == "m1" {
            let error = serde_json::json!({"error": {"message": "a-m1 down"}});
            (503, error.to_string().into_bytes(), "application/json")
        } else {
            (
                200,
                openai_text_reply("served-by-a-m2", "second upstream answers")
                    .to_string()
                    .into_bytes(),
                "application/json",
            )
        }
    });
    let mut upstream_a = CannedUpstream::start(responder_a);
    let mut upstream_b = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("served-by-b", "wrong upstream"),
    ));
    let config = gateway_config(
        &[
            provider("a", upstream_a.addr, "openai", "m1"),
            provider("b", upstream_b.addr, "openai", "m"),
        ],
        &[("a", "m1"), ("b", "m"), ("a", "m2")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, headers, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["model"], "served-by-a-m2");
    assert_eq!(upstream_a.count(), 2);
    assert_eq!(
        upstream_b.count(),
        0,
        "a different source is not contacted while the same source still has an upstream"
    );
    assert!(
        header(&headers, "x-wefton-dropped-fields").is_none(),
        "direct replies carry no translation header"
    );

    gateway.stop().unwrap();
    upstream_a.stop();
    upstream_b.stop();
}

#[test]
fn empty_body_with_200_fails_over_to_the_next_upstream() {
    // Mirrors the spec :269 report (Groq 200 with an empty body at tiny
    // max_tokens): the empty reply is unusable, so the gateway fails over
    // instead of passing it to the client.
    let mut empty = CannedUpstream::start(Arc::new(|_, _| (200, Vec::new(), "application/json")));
    let mut healthy = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("served-by-healthy", "real reply"),
    ));
    let config = gateway_config(
        &[
            provider("empty", empty.addr, "openai", "m"),
            provider("healthy", healthy.addr, "openai", "m"),
        ],
        &[("empty", "m"), ("healthy", "m")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 32,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["model"], "served-by-healthy");
    assert_eq!(empty.count(), 1);
    assert_eq!(healthy.count(), 1);

    gateway.stop().unwrap();
    empty.stop();
    healthy.stop();
}

#[test]
fn excluded_vendor_is_never_contacted_and_the_refusal_is_bilingual() {
    let mut author = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("served-by-author", "must not serve"),
    ));
    let failing = serde_json::json!({"error": {"message": "other down"}});
    let mut other = CannedUpstream::start(json_responder(503, failing));
    let config = gateway_config(
        &[
            provider("author", author.addr, "openai", "m"),
            provider("other", other.addr, "openai", "m"),
        ],
        &[("author", "m"), ("other", "m")],
        "excluded_sources=['author']\n",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 502);
    assert_eq!(
        author.count(),
        0,
        "the excluded author's vendor receives zero requests even when every other upstream fails"
    );
    assert_eq!(other.count(), 1);

    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["error"]["reason"], "gateway_no_eligible_upstream");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("All upstream")
    );
    assert_eq!(
        reply["error"]["message_zh_tw"],
        "所有上游提供者均失敗或受到限制"
    );
    assert_no_english_in_zh(
        reply["error"]["message_zh_tw"].as_str().unwrap(),
        "gateway_no_eligible_upstream",
    );

    gateway.stop().unwrap();
    author.stop();
    other.stop();
}

#[test]
fn fully_excluded_route_refuses_without_contacting_anyone() {
    let mut first = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("up-o", "must not serve"),
    ));
    let mut second = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("up-o", "must not serve"),
    ));
    let config = gateway_config(
        &[
            provider("a", first.addr, "openai", "m"),
            provider("b", second.addr, "openai", "m"),
        ],
        &[("a", "m"), ("b", "m")],
        "excluded_sources=['a', 'b']\n",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 502);
    assert_eq!(first.count(), 0);
    assert_eq!(second.count(), 0);

    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["type"], "error");
    assert_eq!(reply["error"]["reason"], "gateway_no_eligible_upstream");
    assert_eq!(
        reply["error"]["message"],
        "No eligible upstream available for this request"
    );
    assert_eq!(reply["error"]["message_zh_tw"], "此要求沒有可用的上游");
    assert_no_english_in_zh(
        reply["error"]["message_zh_tw"].as_str().unwrap(),
        "gateway_no_eligible_upstream",
    );

    gateway.stop().unwrap();
    first.stop();
    second.stop();
}

#[test]
fn truncated_anthropic_stream_signals_error_not_success() {
    // The upstream closes after a text delta without message_stop: the
    // OpenAI client must see an error, never a finish.
    let sse = [
        "event: message_start",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_cut\",\"model\":\"up-a\"}}",
        "",
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}",
        "",
    ]
    .join("\n")
    .into_bytes();
    let mut upstream = CannedUpstream::start(Arc::new(move |_, _| {
        (200, sse.clone(), "text/event-stream")
    }));
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "stream me"}],
        "max_tokens": 32,
        "stream": true,
    });
    let (status, _, body) = post_gateway_stream(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let frames = sse_frames(&body);
    assert!(
        frames.iter().any(|f| f.get("error").is_some()),
        "truncated upstream surfaces an error, got {frames:?}"
    );
    assert!(
        !frames.iter().any(|f| f
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("finish_reason"))
            .is_some_and(|r| !r.is_null())),
        "no successful finish for a truncated upstream"
    );

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn truncated_openai_stream_signals_error_not_success() {
    // The upstream closes after content chunks without [DONE]: the
    // Anthropic client must see an error event, never message_stop.
    let sse = [
        "data: {\"id\":\"chatcmpl_cut\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"par\"}}]}",
        "",
    ]
    .join("\n")
    .into_bytes();
    let mut upstream = CannedUpstream::start(Arc::new(move |_, _| {
        (200, sse.clone(), "text/event-stream")
    }));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "stream me"}],
        "max_tokens": 32,
        "stream": true,
    });
    let (status, _, body) = post_gateway_stream(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let frames = sse_frames(&body);
    assert!(
        frames
            .iter()
            .any(|f| f.get("type").and_then(|t| t.as_str()) == Some("error")),
        "truncated upstream surfaces an error, got {frames:?}"
    );
    assert!(
        !frames
            .iter()
            .any(|f| f.get("type").and_then(|t| t.as_str()) == Some("message_stop")),
        "no message_stop for a truncated upstream"
    );

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn malformed_upstream_response_fails_over_to_the_next_upstream() {
    // The first upstream answers 200 with a contentless message; the
    // gateway fails over instead of converting an empty success.
    let bad = serde_json::json!({"id": "c", "choices": [{"message": {}}]});
    let mut failing = CannedUpstream::start(json_responder(200, bad));
    let mut healthy = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("served-by-healthy", "real reply"),
    ));
    let config = gateway_config(
        &[
            provider("bad", failing.addr, "openai", "m"),
            provider("healthy", healthy.addr, "openai", "m"),
        ],
        &[("bad", "m"), ("healthy", "m")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 32,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["content"][0]["text"], "real reply");
    assert_eq!(failing.count(), 1);
    assert_eq!(healthy.count(), 1);

    gateway.stop().unwrap();
    failing.stop();
    healthy.stop();
}

#[test]
fn request_translation_failure_does_not_echo_request_content() {
    // A credential-shaped message role cannot be translated; the refusal
    // must not echo it back.
    let sentinel = "x-sk-probe-SECRET-99";
    let mut upstream = CannedUpstream::start(json_responder(
        200,
        anthropic_text_reply("up-a", "must not serve"),
    ));
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": sentinel, "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 502);
    assert_eq!(upstream.count(), 0);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        !text.contains(sentinel),
        "refusal echoes request content: {text}"
    );
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["error"]["reason"], "gateway_no_eligible_upstream");

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn failover_attempts_share_one_deadline() {
    // Keep all replies pending until the gateway has delivered its verdict.
    // The fallback still exceeds the shared one-second request budget.
    struct LateUpstreams {
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
        servers: [CannedUpstream; 3],
    }

    impl Drop for LateUpstreams {
        fn drop(&mut self) {
            let (done, ready) = &*self.release;
            *done.lock().unwrap() = true;
            ready.notify_all();
            for server in &mut self.servers {
                server.stop();
            }
        }
    }

    let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let pending = release.clone();
    let slow: Responder = Arc::new(move |_, _| {
        let (done, ready) = &*pending;
        drop(
            ready
                .wait_timeout_while(done.lock().unwrap(), Duration::from_secs(120), |done| {
                    !*done
                })
                .unwrap(),
        );
        (
            200,
            openai_text_reply("too-late", "too late")
                .to_string()
                .into_bytes(),
            "application/json",
        )
    });
    let upstreams = LateUpstreams {
        release,
        servers: std::array::from_fn(|_| CannedUpstream::start(slow.clone())),
    };
    let [first, second, third] = &upstreams.servers;
    let config = gateway_config(
        &[
            provider("a", first.addr, "openai", "m"),
            provider("b", second.addr, "openai", "m"),
            provider("c", third.addr, "openai", "m"),
        ],
        &[("a", "m"), ("b", "m"), ("c", "m")],
        "upstream_timeout_secs=1\n",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 8,
    });
    let started = std::time::Instant::now();
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    let elapsed = started.elapsed();
    assert_eq!(status, 502);
    assert!(
        elapsed < Duration::from_secs(60),
        "one deadline bounds all attempts, took {elapsed:?}"
    );
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["error"]["reason"], "gateway_no_eligible_upstream");

    let attempts = upstreams.servers.each_ref().map(CannedUpstream::count);
    assert!(
        attempts[0] > 0,
        "no request reached the first upstream: {attempts:?}"
    );
    assert_eq!(
        &attempts[1..],
        &[0, 0],
        "the first timeout spent the shared budget"
    );
    gateway.stop().unwrap();
    drop(upstreams);
}

#[test]
fn tool_results_precede_text_in_the_translated_request() {
    // An Anthropic user turn carrying text plus tool results must reach
    // the OpenAI upstream with the tool messages directly after their
    // assistant call, ahead of the user text.
    let mut upstream =
        CannedUpstream::start(json_responder(200, openai_text_reply("up-o", "noted")));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [
            {"role": "user", "content": "weather?"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call_1", "name": "get_weather",
                 "input": {"city": "Taipei"}},
            ]},
            {"role": "user", "content": [
                {"type": "text", "text": "it says:"},
                {"type": "tool_result", "tool_use_id": "call_1", "content": "25C"},
            ]},
        ],
        "max_tokens": 32,
    });
    let (status, _, _) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    let roles: Vec<&str> = sent["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "tool", "user"]);
    assert!(sent["messages"][1].get("tool_calls").is_some());
    assert_eq!(sent["messages"][2]["tool_call_id"], "call_1");
    assert_eq!(sent["messages"][3]["content"], "it says:");

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn parallel_tool_calls_maps_inside_tool_choice() {
    // OpenAI -> Anthropic: the flag nests inside the mapped choice.
    let mut upstream =
        CannedUpstream::start(json_responder(200, anthropic_text_reply("up-a", "ok")));
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);
    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
        "tool_choice": "auto",
        "parallel_tool_calls": false,
    });
    let (status, _, _) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let seen = upstream.requests();
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(
        sent["tool_choice"],
        serde_json::json!({"type": "auto", "disable_parallel_tool_use": true})
    );
    assert!(sent.get("disable_parallel_tool_use").is_none());
    gateway.stop().unwrap();
    upstream.stop();

    // Anthropic -> OpenAI: the flag is read from inside the choice.
    let mut upstream = CannedUpstream::start(json_responder(200, openai_text_reply("up-o", "ok")));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);
    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
        "tool_choice": {"type": "auto", "disable_parallel_tool_use": true},
    });
    let (status, _, _) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let seen = upstream.requests();
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["parallel_tool_calls"], false);
    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn translated_openai_stream_requests_usage() {
    // The Anthropic client's stream reaches the OpenAI upstream with
    // stream_options.include_usage, so usage survives translation.
    let sse = openai_sse_fixture();
    let mut upstream = CannedUpstream::start(Arc::new(move |_, _| {
        (200, sse.clone(), "text/event-stream")
    }));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "stream me"}],
        "max_tokens": 32,
        "stream": true,
    });
    let (status, _, _) = post_gateway_stream(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let seen = upstream.requests();
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["stream_options"]["include_usage"], true);

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn disabled_cross_source_failover_never_leaves_the_first_source() {
    let failing = serde_json::json!({"error": {"message": "a1 down"}});
    let mut failing_upstream = CannedUpstream::start(json_responder(503, failing));
    let mut other_upstream = CannedUpstream::start(json_responder(
        200,
        openai_text_reply("served-by-b", "must not serve"),
    ));
    let config = gateway_config(
        &[
            provider("a", failing_upstream.addr, "openai", "m"),
            provider("b", other_upstream.addr, "openai", "m"),
        ],
        &[("a", "m"), ("b", "m")],
        "cross_source_failover=false\n",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 502);
    assert_eq!(failing_upstream.count(), 1);
    assert_eq!(
        other_upstream.count(),
        0,
        "cross-source failover is off: the other source is never contacted"
    );
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["error"]["reason"], "gateway_no_eligible_upstream");

    gateway.stop().unwrap();
    failing_upstream.stop();
    other_upstream.stop();
}
