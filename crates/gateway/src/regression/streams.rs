use super::*;
use crate::state::ModelStats;
use std::time::Instant;

/// A minimal chat answer: a 200 that is no answer of the route's API
/// becomes our fault instead of passing through.
const CHAT_ANSWER: &str = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"neutral-ok"},"finish_reason":"stop"}]}"#;

fn openai_sse(contents: &[&str]) -> String {
    contents
        .iter()
        .map(|c| {
            [
                "data: {\"choices\":[{\"delta\":{\"content\":\"",
                c,
                "\"}}]}\n\n",
            ]
            .concat()
        })
        .collect()
}

fn tagged_chat(stream: bool) -> serde_json::Value {
    json!({"model":"route","messages":[{"role":"user","content":"hi"}],
        "max_tokens":9,"stream":stream,
        "stream_options":{"include_usage":true}})
}

fn post_tagged(
    server: &Server,
    path: &str,
    tag: &str,
    body: serde_json::Value,
) -> reqwest::RequestBuilder {
    server
        .req(Method::POST, path)
        .header(routes::TURN_TAG_HEADER, tag)
        .json(&body)
}

#[tokio::test]
async fn crgateway_01_empty_stream_failover() {
    // An explicitly empty 200 stream is not a usable reply: fail over to
    // the next upstream instead of streaming a truncated body.
    let a = Stub::fixed("").await;
    let b = Stub::fixed(openai_sse(&["b1"])).await;
    let server = Server::new(config(&[&a, &b])).await;
    let body = drain(server.post(CHAT, true)).await;
    assert!(body.contains("b1"), "got: {body}");
    assert_eq!(a.calls().len(), 1);
    assert_eq!(b.calls().len(), 1);
    // Exhaustion on every source is a 502, never an empty success.
    let a2 = Stub::fixed("").await;
    let b2 = Stub::fixed("").await;
    let empty = Server::new(config(&[&a2, &b2])).await;
    let res = empty.post(CHAT, true).send().await.unwrap();
    assert_eq!(res.status(), 502);
}

/// The same empty-stream rule through a translating route.
#[tokio::test]
async fn crgateway_01_empty_stream_failover_translated() {
    let a = Stub::fixed("").await;
    let b = Stub::fixed(
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hola\"}}\n\n\
         data: {\"type\":\"message_stop\"}\n\n",
    )
    .await;
    let mut cfg = config(&[&a, &b]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    cfg.providers[1].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let body = drain(server.post(CHAT, true)).await;
    assert!(body.contains("hola"), "got: {body}");
    assert_eq!(a.calls().len(), 1);
    assert_eq!(b.calls().len(), 1);
}

#[tokio::test]
async fn crgateway_01_disconnect_is_neutral() {
    // A dropped downstream must not trip a healthy model: with threshold
    // and capacity one, the next call still succeeds and no probe is left
    // held.
    let a = Stub::serve(|i| async move {
        if i != 1 {
            return CHAT_ANSWER.into_response();
        }
        use futures_util::stream::{iter, pending};
        let first = Ok::<_, axum::Error>(Bytes::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
        ));
        Response::new(Body::from_stream(iter(vec![first]).chain(pending())))
    })
    .await;
    let mut cfg = config(&[&a]);
    cfg.server.circuit_failure_threshold = 1;
    cfg.server.max_in_flight_requests = 1;
    let server = Server::new(cfg).await;
    // Half-open so the admission holds observable probes.
    *server.state().providers[0].circuit.write().await = CircuitState::HalfOpen;
    *server.state().providers[0]
        .model_health
        .get("m")
        .circuit
        .write()
        .await = CircuitState::HalfOpen;
    let res = server.post(CHAT, true).send().await.unwrap();
    assert_eq!(res.status(), 200);
    // Read one event, then drop the body while the stub holds the stream.
    let mut stream = res.bytes_stream();
    use futures_util::StreamExt;
    stream.next().await;
    drop(stream);
    let state = server.state();
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if !p.probe_in_flight.load(Ordering::SeqCst) && !m.probe_in_flight.load(Ordering::SeqCst) {
            break;
        }
        assert!(Instant::now() < deadline, "probes never released");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Neutral means untouched: successes stay zero and the half-open
    // circuits are unchanged.
    assert_eq!(p.successes.load(Ordering::SeqCst), 0);
    assert_eq!(*p.circuit.read().await, CircuitState::HalfOpen);
    assert_eq!(*m.circuit.read().await, CircuitState::HalfOpen);
    assert!(drain(server.post(CHAT, false)).await.contains("neutral-ok"));
}

/// Dropping the receiver while the worker is blocked on a full queue is
/// the same neutral event, not a provider failure.
#[tokio::test]
async fn crgateway_01_disconnect_during_send_is_neutral() {
    // An endless upstream guarantees the worker is still producing when
    // the drop lands, so it must block on send and then abandon.
    let a = Stub::serve(|i| async move {
        if i != 1 {
            return CHAT_ANSWER.into_response();
        }
        // Use chat chunks, not faults: a terminal fault stops the
        // stream, so filler must pass the gate to keep the worker
        // producing (blocked on send) when the drop lands.
        let chunk = || {
            Ok::<_, axum::Error>(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
            ))
        };
        Response::new(Body::from_stream(futures_util::stream::repeat_with(chunk)))
    })
    .await;
    let mut cfg = config(&[&a]);
    cfg.server.circuit_failure_threshold = 1;
    cfg.server.max_in_flight_requests = 1;
    let server = Server::new(cfg).await;
    // Half-open so the admission holds observable probes.
    *server.state().providers[0].circuit.write().await = CircuitState::HalfOpen;
    *server.state().providers[0]
        .model_health
        .get("m")
        .circuit
        .write()
        .await = CircuitState::HalfOpen;
    let res = server.post(CHAT, true).send().await.unwrap();
    assert_eq!(res.status(), 200);
    drop(res);
    let state = server.state();
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if !p.probe_in_flight.load(Ordering::SeqCst) && !m.probe_in_flight.load(Ordering::SeqCst) {
            break;
        }
        assert!(Instant::now() < deadline, "probes never released");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // No success was ever recorded: the stream never completed.
    assert_eq!(p.successes.load(Ordering::SeqCst), 0);
    assert_eq!(*p.circuit.read().await, CircuitState::HalfOpen);
    assert_eq!(*m.circuit.read().await, CircuitState::HalfOpen);
    assert!(drain(server.post(CHAT, false)).await.contains("neutral-ok"));
}

#[tokio::test]
async fn crgateway_01_direct_sse_failure() {
    // A direct error event is replaced by our own fault frame and the stream
    // ends there; it charges a model failure (no success, open circuit at
    // threshold one) and the next request uses the healthy source.
    use crate::provider_error::ProviderFault;
    for anthropic in [false, true] {
        let payload = if anthropic {
            "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"overloaded\"}}"
        } else {
            "{\"error\":{\"message\":\"overloaded\",\"type\":\"overloaded_error\"}}"
        };
        let error_body = if anthropic {
            format!("event: error\ndata: {payload}\n\n")
        } else {
            format!("data: {payload}\n\n")
        };
        let fault = ProviderFault::of_frame(payload, "m");
        let wanted = if anthropic {
            format!("event: error\ndata: {}\n\n", fault.anthropic())
        } else {
            format!("data: {}\n\n", fault.openai())
        };
        let a = Stub::fixed(error_body).await;
        // The follow-up request is not a stream: an answer, in the
        // provider's own shape.
        let b = Stub::fixed(if anthropic {
            "{\"type\":\"message\",\"content\":[{\"type\":\"text\",\"text\":\"fine\"}]}"
        } else {
            CHAT_ANSWER
        })
        .await;
        let mut cfg = config(&[&a, &b]);
        if anthropic {
            cfg.providers[0].api = config::ApiFormat::Anthropic;
            cfg.providers[1].api = config::ApiFormat::Anthropic;
        }
        cfg.server.circuit_failure_threshold = 1;
        let server = Server::new(cfg).await;
        let body = if anthropic {
            drain(
                server
                    .req(Method::POST, "messages")
                    .json(&json!({"model":"route","max_tokens":9,
                        "messages":[{"role":"user","content":"hi"}],"stream":true})),
            )
            .await
        } else {
            drain(server.post(CHAT, true)).await
        };
        assert_eq!(body, wanted, "anthropic={anthropic}");
        let state = server.state();
        let p = &state.providers[0];
        assert_eq!(p.successes.load(Ordering::SeqCst), 0);
        assert!(matches!(
            *p.model_health.get("m").circuit.read().await,
            CircuitState::Open { .. }
        ));
        if anthropic {
            drain(
                server
                    .req(Method::POST, "messages")
                    .json(&json!({"model":"route","max_tokens":9,
                        "messages":[{"role":"user","content":"hi"}]})),
            )
            .await;
        } else {
            drain(server.post(CHAT, false)).await;
        }
        assert_eq!(a.calls().len(), 1, "anthropic={anthropic}");
        assert_eq!(b.calls().len(), 1, "anthropic={anthropic}");
    }
}

#[tokio::test]
async fn crgateway_01_direct_chat_usage() {
    // A direct OpenAI chat stream must attribute its terminal usage to
    // the tagged turn: whole, split across chunks, absent and explicit
    // zero.
    let usage = |prompt: u64, completion: u64| {
        format!("data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt},\"completion_tokens\":{completion}}}}}\n\n")
    };
    let run = async |chunks: Vec<String>| {
        let a = Stub::fixed(chunks.concat()).await;
        let server = Server::new(config(&[&a])).await;
        let body = drain(post_tagged(&server, CHAT, "T", tagged_chat(true))).await;
        (server, body)
    };
    // Whole trailing usage.
    let (server, _) = run(vec![
        openai_sse(&["hi"]),
        usage(8, 6),
        "data: [DONE]\n\n".into(),
    ])
    .await;
    let using = server.handle.turn_requests("T");
    assert_eq!(using.len(), 1);
    assert_eq!(using[0].input, Some(8));
    assert_eq!(using[0].output, Some(6));
    // Usage split across chunk boundaries.
    let split = usage(8, 6);
    let mid = split.len() / 2;
    let (server, _) = run(vec![
        openai_sse(&["hi"]),
        split[..mid].to_string(),
        split[mid..].to_string(),
        "data: [DONE]\n\n".into(),
    ])
    .await;
    let using = server.handle.turn_requests("T");
    assert_eq!(using.len(), 1);
    assert_eq!(using[0].input, Some(8));
    assert_eq!(using[0].output, Some(6));
    // Absent usage stays unknown.
    let (server, _) = run(vec![openai_sse(&["hi"]), "data: [DONE]\n\n".into()]).await;
    let using = server.handle.turn_requests("T");
    assert_eq!(using.len(), 1);
    assert!(using[0].input.is_none() && using[0].output.is_none());
    // A reported zero survives.
    let (server, _) = run(vec![
        openai_sse(&["hi"]),
        usage(0, 0),
        "data: [DONE]\n\n".into(),
    ])
    .await;
    let using = server.handle.turn_requests("T");
    assert_eq!(using.len(), 1);
    assert_eq!(using[0].input, Some(0));
    assert_eq!(using[0].output, Some(0));
}

fn anthropic_usage_stream(start_usage: &str, delta_usage: &str, tail_ending: &str) -> String {
    [
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\
       \"role\":\"assistant\",\"model\":\"m\",\"content\":[],\"usage\":",
        start_usage,
        "}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":",
        delta_usage,
        "}\n\n",
        "data: {\"type\":\"message_stop\"}",
        tail_ending,
    ]
    .concat()
}

#[tokio::test]
async fn crgateway_01_usage_event_framing() {
    // One raw Anthropic usage correction must attribute identically whole,
    // split across chunks, split across data lines at a JSON token
    // boundary and unterminated at EOF, on translated and direct paths
    //
    let start = "{\"input_tokens\":0,\"output_tokens\":1}";
    let delta = "{\"input_tokens\":8,\"output_tokens\":6}";
    let whole = anthropic_usage_stream(start, delta, "\n\n");
    let line_split =
        {
            let (head, tail) = delta.split_at(delta.find(',').unwrap() + 1);
            ["data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\
           \"role\":\"assistant\",\"model\":\"m\",\"content\":[],\"usage\":",
         start,
         "}}\n\n",
         "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":",
         head,
         "\n",
         "data: ",
         tail,
         "}\n\n",
         "data: {\"type\":\"message_stop\"}\n\n"]
            .concat()
        };
    let unterminated = anthropic_usage_stream(start, delta, "");
    // An output-only correction retains the earlier input and cache.
    let output_only = anthropic_usage_stream(
        "{\"input_tokens\":5,\"output_tokens\":0,\"cache_read_input_tokens\":2}",
        "{\"output_tokens\":6}",
        "\n\n",
    );
    for translated in [true, false] {
        let run_case = async |bytes: Vec<u8>| {
            let a = Stub::fixed(bytes).await;
            let mut cfg = config(&[&a]);
            cfg.providers[0].api = config::ApiFormat::Anthropic;
            let server = Server::new(cfg).await;
            if translated {
                drain(post_tagged(&server, CHAT, "T", tagged_chat(true))).await;
            } else {
                drain(
                    server
                        .req(Method::POST, "messages")
                        .header(routes::TURN_TAG_HEADER, "T")
                        .json(&json!({"model":"route","max_tokens":9,
                            "messages":[{"role":"user","content":"hi"}],
                            "stream":true})),
                )
                .await;
            }
            server.handle.turn_requests("T")
        };
        // Whole events.
        let using = run_case(whole.clone().into_bytes()).await;
        assert_eq!(using.len(), 1, "translated={translated}");
        assert_eq!(using[0].input, Some(8));
        assert_eq!(using[0].output, Some(6));
        // Split across data lines at a JSON token boundary.
        let using = run_case(line_split.clone().into_bytes()).await;
        assert_eq!(using.len(), 1, "translated={translated}");
        assert_eq!(using[0].input, Some(8));
        assert_eq!(using[0].output, Some(6));
        // Unterminated at EOF.
        let using = run_case(unterminated.clone().into_bytes()).await;
        assert_eq!(using.len(), 1, "translated={translated}");
        assert_eq!(using[0].input, Some(8));
        assert_eq!(using[0].output, Some(6));
        // Output-only correction retains the input and cache numbers
        // the provider wrote (5 and 2, never their sum).
        let using = run_case(output_only.clone().into_bytes()).await;
        assert_eq!(using.len(), 1, "translated={translated}");
        assert_eq!(using[0].input, Some(5));
        assert_eq!(using[0].output, Some(6));
        assert_eq!(using[0].cache_read, Some(2));
    }
}

#[tokio::test]
async fn crgateway_01_stream_session_pin() {
    // The session key pins to the server only after the stream succeeds:
    // the recovery then reuses the pinned source.
    let a = Stub::serve(|i| async move {
        if i == 1 {
            return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
        }
        (openai_sse(&["a-ok"]) + "data: [DONE]\n\n").into_response()
    })
    .await;
    let b = Stub::fixed(openai_sse(&["b1"]) + "data: [DONE]\n\n").await;
    let mut cfg = config(&[&a, &b]);
    cfg.policies
        .insert("route".into(), config::PolicyConfig::Priority);
    let server = Server::new(cfg).await;
    let post = |key: Option<&str>| {
        let mut req = server.post(CHAT, true);
        if let Some(key) = key {
            req = req.header("x-session-id", key);
        }
        req
    };
    assert!(drain(post(Some("S"))).await.contains("b1"));
    assert!(drain(post(Some("S"))).await.contains("b1"));
    assert!(drain(post(Some("other"))).await.contains("a-ok"));
    assert_eq!(a.calls().len(), 2);
    assert_eq!(b.calls().len(), 2);
}

#[tokio::test]
async fn crgateway_01_latency_per_attempt() {
    // A delayed failure then a fast stream: the serving model learns its
    // own TTFT and end-to-end, while only the route latency includes the
    // failed attempt.
    let a = Stub::serve(|_| async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    })
    .await;
    let b = Stub::serve(|_| async {
        // Headers now, first event after 150ms, EOF 150ms later.
        let paced = futures_util::stream::unfold(0u8, |n| async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            match n {
                0 => Some((
                    Ok::<_, axum::Error>(Bytes::from(openai_sse(&["token"]))),
                    1u8,
                )),
                1 => Some((Ok(Bytes::from("data: [DONE]\n\n")), 2u8)),
                _ => None,
            }
        });
        Response::new(Body::from_stream(paced))
    })
    .await;
    let mut cfg = config(&[&a, &b]);
    cfg.policies
        .insert("route".into(), config::PolicyConfig::Priority);
    let server = Server::new(cfg).await;
    // First event ~150ms after headers, EOF ~150ms later.
    let _ = drain(server.post(CHAT, true)).await;
    let state = server.state();
    let model = state.providers[1]
        .model_stats
        .counters(&ModelStats::key("p1", "m"));
    let route = state.route_stats.counters("route");
    assert_eq!(model.ttft.count(), 1);
    let ttft = model.ttft.mean().unwrap();
    assert!(ttft > 0.0, "ttft {ttft}");
    let model_latency = model.latency.mean().unwrap();
    assert!(model_latency >= 250.0, "model latency {model_latency}");
    let route_latency = route.latency.mean().unwrap();
    assert!(
        route_latency >= 550.0,
        "route latency {route_latency} must include the failed attempt"
    );
    assert!(
        route_latency > model_latency,
        "route {route_latency} vs model {model_latency}"
    );
    assert_eq!(state.providers[1].successes.load(Ordering::SeqCst), 1);

    // Buffered success must also record only the serving attempt's
    // latency on the model; only route latency includes the failed A
    // attempt.
    let buf_a = Stub::serve(|_| async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    })
    .await;
    let buf_b = Stub::serve(|_| async {
        tokio::time::sleep(Duration::from_millis(40)).await;
        Json(json!({"id":"c1","choices":[{"message":{"role":"assistant","content":"ok"}}]}))
            .into_response()
    })
    .await;
    let mut buf_cfg = config(&[&buf_a, &buf_b]);
    buf_cfg
        .policies
        .insert("route".into(), config::PolicyConfig::Priority);
    let buf_server = Server::new(buf_cfg).await;
    let _ = drain(buf_server.post(CHAT, false)).await;
    let buf_state = buf_server.state();
    let buf_model = buf_state.providers[1]
        .model_stats
        .counters(&ModelStats::key("p1", "m"));
    let buf_route = buf_state.route_stats.counters("route");
    let buf_model_latency = buf_model.latency.mean().unwrap();
    let buf_route_latency = buf_route.latency.mean().unwrap();
    assert!(
        buf_model_latency < 250.0,
        "buffered model latency {buf_model_latency} must exclude failed attempt"
    );
    assert!(
        buf_route_latency >= 300.0 && buf_route_latency > buf_model_latency,
        "buffered route {buf_route_latency} vs model {buf_model_latency}"
    );
}

#[tokio::test]
async fn crgateway_01_stream_backoff_deadline() {
    // An unpolled downstream must not park the producer past the request
    // deadline: the worker exits, releases its probes and charges nothing
    //
    let a = Stub::serve(|i| async move {
        if i != 1 {
            return CHAT_ANSWER.into_response();
        }
        // Complete 64 KiB answer events, as a real stream sends them: the
        // worker forwards event by event and feels the downstream
        // backpressure. (Events without an answer frame are dropped, so
        // bare bytes would never fill the queue.)
        let chunk = || {
            let mut event = b"data: {\"choices\":[{\"delta\":{\"content\":\"".to_vec();
            event.extend_from_slice(&vec![b'x'; 65536]);
            event.extend_from_slice(b"\"}}]}\n\n");
            Ok::<_, axum::Error>(Bytes::from(event))
        };
        Response::new(Body::from_stream(futures_util::stream::repeat_with(chunk)))
    })
    .await;
    let mut cfg = config(&[&a]);
    cfg.server.upstream_timeout_secs = 1;
    cfg.server.circuit_failure_threshold = 1;
    let server = Server::new(cfg).await;
    // Half-open so the admission holds observable probes.
    *server.state().providers[0].circuit.write().await = CircuitState::HalfOpen;
    *server.state().providers[0]
        .model_health
        .get("m")
        .circuit
        .write()
        .await = CircuitState::HalfOpen;
    let res = server.post(CHAT, true).send().await.unwrap();
    assert_eq!(res.status(), 200);
    // Hold the body alive without polling it: backpressure must end the
    // worker within the deadline plus tolerance.
    let state = server.state();
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if !p.probe_in_flight.load(Ordering::SeqCst) && !m.probe_in_flight.load(Ordering::SeqCst) {
            break;
        }
        assert!(Instant::now() < deadline, "producer never exited");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // No provider failure was charged for downstream backoff.
    assert_eq!(p.successes.load(Ordering::SeqCst), 0);
    assert_eq!(*m.circuit.read().await, CircuitState::HalfOpen);
    drop(res);
    assert!(drain(server.post(CHAT, false)).await.contains("neutral-ok"));
}

#[tokio::test]
async fn crgateway_01_reload_prunes_state() {
    // A hundred single-route reloads must not accumulate route, model or
    // health entries; the live route keeps working.
    let stub = Stub::fixed(CHAT_ANSWER).await;
    let base = config(&[&stub]);
    let template = base.virtual_models["route"].clone();
    let server = Server::new(base).await;
    for i in 0..100 {
        let name = format!("r{i:03}");
        let mut cfg = config(&[&stub]);
        cfg.server.default_model = None;
        cfg.virtual_models.clear();
        cfg.virtual_models.insert(name.clone(), template.clone());
        server.handle.reload(cfg).unwrap();
        let body = drain(
            server
                .req(Method::POST, "chat/completions")
                .json(&json!({"model": name, "messages":[{"role":"user","content":"hi"}]})),
        )
        .await;
        assert!(body.contains("neutral-ok"), "{body}");
    }
    let state = server.state();
    assert_eq!(state.route_stats.len(), 1);
    assert_eq!(state.providers[0].model_stats.len(), 1);
    assert_eq!(state.providers[0].model_health.len(), 1);
}

#[tokio::test]
async fn crgateway_01_last_failure_is_current() {
    // A mid-body upstream truncation is attributed to the current
    // provider with its own status and decode failure. The answer names
    // every candidate, so the earlier 503 is named too, on its own
    // candidate and never on this one. The break comes half a second
    // after the first chunk, so the gateway is deterministically
    // inside the body read.
    let b = Stub::serve(|_| async {
        use futures_util::StreamExt;
        let first =
            futures_util::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from("0123456789"))]);
        let cut = futures_util::stream::once(async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-body cut"))
        });
        Response::new(Body::from_stream(first.chain(cut)))
    })
    .await;
    let a = Stub::fixed((StatusCode::SERVICE_UNAVAILABLE, "first")).await;
    let server = Server::new(config(&[&a, &b])).await;
    let res = server.post(CHAT, false).send().await.unwrap();
    assert_eq!(res.status(), 502);
    let body = res.text().await.unwrap();
    assert!(
        body.contains("p0/m failed with status 503: the provider had an internal server error"),
        "got: {body}"
    );
    assert!(
        body.contains("p1/m failed with status 200: upstream p1 response body could not be read"),
        "got: {body}"
    );
    // A local request-translation failure is attributed to the current
    // provider with no HTTP status of its own, never with the earlier
    // attempt's 503. A stays OpenAI so it answers 503 first; only B
    // translates.
    // Answer-shaped but untranslatable, so the failure stays a
    // response-translation failure with the status actually seen.
    let tb = Stub::fixed(Json(json!({"type":"message","content":[{"type":"text"}]}))).await;
    let mut cfg = config(&[&a, &tb]);
    cfg.providers[1].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let bad = json!({"model":"route","messages":[{"role":"assistant",
        "tool_calls":[{"id":"t","type":"function",
        "function":{"name":"f","arguments":"not-json"}}]}]});
    let res = server
        .req(Method::POST, "chat/completions")
        .json(&bad)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    let body = res.text().await.unwrap();
    assert!(
        body.contains("p0/m failed with status 503: the provider had an internal server error"),
        "got: {body}"
    );
    assert!(
        body.contains("p1/m not usable: request cannot be translated for it"),
        "got: {body}"
    );
    // A response-translation failure carries the status actually seen
    // (the upstream answered 200), never an earlier attempt's 503.
    let res = server.post(CHAT, false).send().await.unwrap();
    assert_eq!(res.status(), 502);
    let body = res.text().await.unwrap();
    assert_eq!(tb.calls().len(), 1);
    assert!(
        body.contains("p0/m failed with status 503: the provider had an internal server error"),
        "got: {body}"
    );
    assert!(
        body.contains("p1/m failed with status 200: upstream p1 response cannot be translated"),
        "got: {body}"
    );
}

#[tokio::test]
async fn crgateway_01_reserved_drop_header() {
    // A forged upstream drop-count header never reaches the client on
    // direct paths; on translated paths the header carries only the
    // computed count.
    fn forged(body: &str) -> Response {
        let mut res = Response::new(Body::from(body.to_string()));
        res.headers_mut()
            .insert("x-wefton-dropped-fields", HeaderValue::from_static("47"));
        res
    }
    // Direct JSON.
    let a = Stub::serve(|_| async {
        forged("{\"ok\":true,\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}")
    })
    .await;
    let server = Server::new(config(&[&a])).await;
    let res = server.post(CHAT, false).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers().get("x-wefton-dropped-fields").is_none());
    // Direct SSE.
    let res = server.post(CHAT, true).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers().get("x-wefton-dropped-fields").is_none());
    // Direct client error through the Anthropic passthrough shape.
    let e = Stub::serve(|_| async {
        let mut res = forged("{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\"}}");
        *res.status_mut() = StatusCode::BAD_REQUEST;
        res
    })
    .await;
    let mut cfg = config(&[&e]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let res = server
        .req(Method::POST, "messages")
        .json(&json!({"model":"route","max_tokens":9,
            "messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    assert!(res.headers().get("x-wefton-dropped-fields").is_none());
    // Translated: header carries only the computed count (zero here).
    let t = Stub::serve(|_| async {
        forged("{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"hi\"}],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}")
    })
    .await;
    let mut cfg = config(&[&t]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let res = server.post(CHAT, false).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["x-wefton-dropped-fields"], "0");
}
