use super::*;

#[tokio::test]
async fn crgateway_01_shutdown_stops_work() {
    let (seen, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (s, g) = (seen.clone(), go.clone());
    let a =
        Stub::serve(move |_| gated(s.clone(), g.clone(), StatusCode::SERVICE_UNAVAILABLE)).await;
    // An answer-shaped body: a 200 that is no answer of the route's API
    // becomes our fault instead of passing through.
    let b = Stub::fixed((
        StatusCode::OK,
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"late"},"finish_reason":"stop"}]}"#,
    ))
    .await;
    let mut cfg = config(&[&a, &b]);
    cfg.server.shutdown_timeout_secs = 0;
    let server = Server::new(cfg).await;
    let sibling = Server::new(config(&[&b])).await;
    let pending = tokio::spawn(server.post(CHAT, false).send());
    wait(&seen).await;
    server.handle.shutdown().await;
    go.notify_one();
    let reply = pending.await.unwrap();
    assert!(b.calls().is_empty(), "late failover {:?}", b.calls());
    assert!(reply.is_err() || !reply.unwrap().status().is_success());
    assert!(
        drain(sibling.post(CHAT, false)).await.contains("late"),
        "the sibling still serves"
    );
}

#[tokio::test]
async fn crgateway_01_owner_source_boundary() {
    let a = Stub::fixed(StatusCode::SERVICE_UNAVAILABLE).await;
    let b = Stub::fixed("{}").await;
    let mut cfg = config(&[&a, &b]);
    cfg.server.cross_source_failover = false;
    let server = Server::new(cfg.clone()).await;
    for (method, path) in [
        (Method::GET, "responses/r1"),
        (Method::POST, "responses/r2/cancel"),
        (Method::DELETE, "responses/r3"),
    ] {
        let r = server.req(method, path).send().await.unwrap();
        assert!(b.calls().is_empty(), "outside first source {:?}", b.calls());
        assert!(r.status().is_server_error());
    }
    assert_eq!(a.calls().len(), 3);
    cfg.server.cross_source_failover = true;
    server.handle.reload(cfg.clone()).unwrap();
    drain(server.req(Method::DELETE, "responses/r4")).await;
    assert_eq!(
        b.calls(),
        ["GET /v1/responses/r4", "DELETE /v1/responses/r4"]
    );
    cfg.server.excluded_sources.push("p0".into());
    server.handle.reload(cfg).unwrap();
    drain(server.req(Method::GET, "responses/r5")).await;
    assert_eq!(a.calls().len(), 4);
}

#[tokio::test]
async fn crgateway_01_owner_collections() {
    let a = Stub::serve(|i| async move {
        // The first call creates the response: a response object, the
        // answer a 200 of that route must be. Lookups take the id.
        if i == 1 {
            Json(json!({"id":"x","object":"response","status":"completed","output":[]}))
                .into_response()
        } else {
            Json(json!({"id":"x"})).into_response()
        }
    })
    .await;
    let b = Stub::fixed(Json(json!({"id":"x"}))).await;
    let mut cfg = config(&[&a, &b]);
    for (i, target) in cfg.virtual_models["route"].clone().into_iter().enumerate() {
        cfg.virtual_models.insert(format!("v{i}"), vec![target]);
    }
    let server = Server::new(cfg).await;
    for stream in [false, true] {
        drain(
            server
                .req(Method::POST, "responses")
                .json(&json!({"model":"v0","stream":stream})),
        )
        .await;
        drain(
            server
                .req(Method::POST, "conversations")
                .header("x-wefton-model", "v1")
                .json(&json!({})),
        )
        .await;
        drain(server.req(Method::DELETE, "responses/x")).await;
        assert_eq!(a.calls().last().unwrap(), "DELETE /v1/responses/x");
        drain(server.req(Method::GET, "conversations/x")).await;
    }
    assert_eq!(
        b.calls(),
        ["POST /v1/conversations", "GET /v1/conversations/x"].repeat(2)
    );
}

#[tokio::test]
async fn crgateway_01_owner_lookup_outcomes() {
    let a = Stub::serve(|i| async move {
        if i <= 2 {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        }
    })
    .await;
    let mut cfg = config(&[&a]);
    let server = Server::new(cfg.clone()).await;
    for expected in [502, 404, 502] {
        for r in [
            server.req(Method::GET, "responses/x"),
            server
                .req(Method::POST, "responses")
                .json(&json!({"model":"route","previous_response_id":"x"})),
        ] {
            let res = r.send().await.unwrap();
            assert_eq!(res.status(), expected);
            if !cfg.server.excluded_sources.is_empty() {
                assert!(res
                    .text()
                    .await
                    .unwrap()
                    .contains("gateway_no_eligible_upstream"));
            }
        }
        if expected == 404 {
            cfg.server.excluded_sources.push("p0".into());
            server.handle.reload(cfg.clone()).unwrap();
        }
    }
    assert_eq!(a.calls(), ["GET /v1/responses/x"; 4]);
}

#[tokio::test]
async fn crgateway_01_owner_one_deadline() {
    let a = Stub::serve(|_| std::future::pending()).await;
    let b = Stub::fixed(StatusCode::NOT_FOUND).await;
    let mut cfg = config(&[&a, &b, &b]);
    cfg.server.upstream_timeout_secs = 1;
    let server = Server::new(cfg).await;
    let res = server
        .req(Method::POST, "responses")
        .json(&json!({"model":"route","previous_response_id":"x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(a.calls().len(), 1);
    assert!(b.calls().is_empty(), "probed after budget {:?}", b.calls());
    assert!(res.status().is_server_error());
}

#[tokio::test]
async fn crgateway_01_preserve_base_path() {
    // Answer-shaped for both judges it meets: a chat answer for the OpenAI
    // provider and a message for the Anthropic one after the reload.
    let a = Stub::fixed(Json(json!({"type":"message","content":[{"type":"text","text":"ok"}],
        "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))).await;
    let mut cfg = config(&[&a]);
    cfg.providers[0].base_url = format!("http://{}/proxy/v1", a.addr);
    let server = Server::new(cfg.clone()).await;
    drain(server.post(CHAT, false)).await;
    drain(server.req(Method::GET, "responses/x")).await;
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    server.handle.reload(cfg).unwrap();
    drain(server.post(CHAT, false)).await;
    assert_eq!(
        a.calls(),
        [
            "POST /proxy/v1/chat/completions",
            "GET /proxy/v1/responses/x",
            "GET /proxy/v1/responses/x",
            "POST /proxy/v1/messages"
        ]
    );
}

#[tokio::test]
async fn crgateway_01_owner_lookup_skipped_is_unavailable() {
    let a = Stub::fixed(StatusCode::NOT_FOUND).await;
    let b = Stub::fixed(StatusCode::NOT_FOUND).await;
    let server = Server::new(config(&[&a, &b])).await;
    *server.state().providers[0].circuit.write().await = CircuitState::Open {
        until: std::time::Instant::now() + Duration::from_secs(60),
    };
    let single = Server::new(config(&[&a])).await;
    single.state().providers[0]
        .manual_disabled
        .store(true, Ordering::SeqCst);
    for s in [&server, &single] {
        let res = s.req(Method::GET, "responses/x").send().await.unwrap();
        assert_eq!(res.status(), 502);
        assert!(res
            .text()
            .await
            .unwrap()
            .contains("gateway_no_eligible_upstream"));
    }
}

#[tokio::test]
async fn crgateway_01_reload_keeps_virtual_target_health() {
    let a = Stub::fixed("ok").await;
    let mut cfg = config(&[&a]);
    cfg.providers[0].models = vec!["listed".into()];
    cfg.virtual_models.get_mut("route").unwrap()[0].model = "unlisted".into();
    let server = Server::new(cfg.clone()).await;
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let h = server.state().providers[0].model_health.get("unlisted");
    *h.rate_limited_until.write().await = Some(until);
    server.state().providers[0]
        .model_stats
        .counters(&ModelStats::key("p0", "unlisted"));
    server.handle.reload(cfg).unwrap();
    let s = server.state();
    let p = &s.providers[0];
    let h = p.model_health.get("unlisted");
    assert_eq!(*h.rate_limited_until.read().await, Some(until));
    assert_eq!(p.model_stats.len(), 1);
}
