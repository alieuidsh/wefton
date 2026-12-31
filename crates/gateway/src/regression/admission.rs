use super::*;
use crate::router::{AdaptivePriorityStrategy, Outcome, ProbeClaim, MAX_BACKOFF_SECS};

/// A chat answer shell: a 200 that is no answer of the route's API
/// becomes our fault instead of passing through.
fn answer(content: &str) -> String {
    format!(
        "{{\"choices\":[{{\"index\":0,\"message\":{{\"role\":\"assistant\",\"content\":\"{content}\"}},\"finish_reason\":\"stop\"}}]}}"
    )
}

#[tokio::test]
async fn crgateway_01_cancel_releases_probes() {
    let seen = Arc::new(Notify::new());
    let s = seen.clone();
    let stub = Stub::serve(move |_| gated(s.clone(), Arc::new(Notify::new()), "ok")).await;
    let state = Arc::new(build_app_state(config(&[&stub]), None).unwrap());
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    *p.circuit.write().await = CircuitState::HalfOpen;
    *m.circuit.write().await = CircuitState::HalfOpen;
    let claimed = || {
        (
            p.probe_in_flight.load(Ordering::SeqCst),
            m.probe_in_flight.load(Ordering::SeqCst),
        )
    };
    for block in [false, true] {
        let lock = if block {
            Some(m.circuit.write().await)
        } else {
            None
        };
        let task = tokio::spawn(routes::create_chat_completions(
            State(state.clone()),
            axum::Extension("req".into()),
            Default::default(),
            Bytes::from_static(br#"{"model":"route"}"#),
        ));
        if block {
            tokio::task::yield_now().await;
        } else {
            wait(&seen).await;
        }
        assert_eq!(claimed(), (true, !block));
        task.abort();
        assert!(task.await.err().unwrap().is_cancelled());
        drop(lock);
        assert_eq!(claimed(), (false, false));
    }
    let strategy = AdaptivePriorityStrategy::default();
    // The first admission stays in flight (guard held): exactly one new
    // probe is possible.
    let first = strategy.select_entry(&[(p, "m")]).await;
    assert!(first.is_some());
    assert!(strategy.select_entry(&[(p, "m")]).await.is_none());
    drop(first);
}

#[tokio::test]
async fn crgateway_01_concurrent_retry_after() {
    let stub = Stub::fixed("ok").await;
    let state = build_app_state(config(&[&stub]), None).unwrap();
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    let strategy = AdaptivePriorityStrategy::default();
    for _ in 0..3 {
        assert!(strategy.select_entry(&[(p, "m")]).await.is_some());
    }
    for (outcome, secs) in [
        (Outcome::RateLimited, 60),
        (Outcome::RateLimited, 1),
        (Outcome::Success, 0),
    ] {
        strategy
            .feedback_entry(
                p,
                "m",
                ProbeClaim::none(),
                outcome,
                Some(Duration::from_secs(secs)),
            )
            .await;
        let hold = *m.rate_limited_until.read().await;
        assert!(
            hold.is_some_and(|t| t.saturating_duration_since(std::time::Instant::now())
                > Duration::from_secs(55)),
            "hold after {secs}s: {hold:?}"
        );
    }
    assert!(strategy.select_entry(&[(p, "m")]).await.is_none());
    assert!(strategy.select_entry(&[(p, "sibling")]).await.is_some());
    *m.rate_limited_until.write().await = Some(std::time::Instant::now());
    assert!(strategy.select_entry(&[(p, "m")]).await.is_some());
}

#[tokio::test]
async fn crgateway_01_bounded_backoff() {
    let stub = Stub::fixed("ok").await;
    let state = build_app_state(config(&[&stub]), None).unwrap();
    let p = &state.providers[0];
    let m = p.model_health.get("m");
    let strategy = AdaptivePriorityStrategy::default();
    // A full burst of admitted failures: 64 concurrent admissions while
    // closed, then a ModelError feedback each. Backoff must stay finite
    // and recoverable, with no panic and no wrapped-around delay.
    let mut claims = Vec::with_capacity(64);
    for _ in 0..64 {
        let Some((_, _, guard)) = strategy.select_entry(&[(p, "m")]).await else {
            panic!("admission wedged before any feedback");
        };
        claims.push(guard.claim());
    }
    for claim in claims {
        strategy
            .feedback_entry(p, "m", claim, Outcome::ModelError, None)
            .await;
    }
    let until = match *p.model_health.get("m").circuit.read().await {
        CircuitState::Open { until } => until,
        other => panic!("model circuit not open after burst: {other:?}"),
    };
    let now = std::time::Instant::now();
    assert!(until > now, "backoff already expired: {until:?}");
    assert!(
        until <= now + Duration::from_secs(MAX_BACKOFF_SECS),
        "backoff exceeds documented cap: {until:?}"
    );
    // An extreme Retry-After is honored but clamped to the same cap.
    strategy
        .feedback_entry(
            p,
            "m",
            ProbeClaim::none(),
            Outcome::RateLimited,
            Some(Duration::from_secs(u64::MAX)),
        )
        .await;
    let hold = *m.rate_limited_until.read().await;
    let checked = std::time::Instant::now();
    assert!(
        hold.is_some_and(|t| t > checked && t <= checked + Duration::from_secs(MAX_BACKOFF_SECS)),
        "extreme retry-after not clamped: {hold:?}"
    );
    // Probe flags come back clean after the burst.
    assert!(!p.probe_in_flight.load(Ordering::SeqCst));
    assert!(!m.probe_in_flight.load(Ordering::SeqCst));
}

#[tokio::test]
async fn crgateway_01_reload_limits() {
    let (seen, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (s, g) = (seen.clone(), go.clone());
    let a = Stub::serve(move |i| {
        let (s, g) = (s.clone(), g.clone());
        async move {
            if i == 1 {
                gated(s, g, answer("ok")).await
            } else {
                answer("ok").into_response()
            }
        }
    })
    .await;
    let mut cfg = config(&[&a]);
    cfg.server.max_in_flight_requests = 2;
    let server = Server::new(cfg.clone()).await;
    let pending = tokio::spawn(drain(server.post(CHAT, false)));
    wait(&seen).await;
    cfg.server.max_in_flight_requests = 1;
    cfg.server.request_log_capacity = 0;
    cfg.server.session_affinity_ttl_secs = 0;
    cfg.server.response_affinity_capacity = 1;
    server.handle.reload(cfg).unwrap();
    let r = server.post(CHAT, false).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert!(r
        .text()
        .await
        .unwrap()
        .contains("gateway_concurrency_limited"));
    go.notify_one();
    pending.await.unwrap();
    drain(
        server
            .post(CHAT, false)
            .header(routes::TURN_TAG_HEADER, "t"),
    )
    .await;
    assert!(server.handle.turn_requests("t").is_empty());
    let state = server.state();
    state.session_affinity.pin("s", "p0");
    assert!(state.session_affinity.pinned_provider("s").is_none());
    state.response_affinity.pin("a", "p0");
    state.response_affinity.pin("b", "p0");
    assert_eq!(state.response_affinity.len(), 1);
}

#[tokio::test]
async fn crgateway_02_reload_bad_scheme() {
    let a = Stub::fixed(answer("old")).await;
    let mut cfg = config(&[&a]);
    let server = Server::new(cfg.clone()).await;
    cfg.providers[0].base_url = "ftp://example.invalid/v1/".into();
    assert!(server.handle.reload(cfg.clone()).is_err());
    assert!(cfg.validate().is_err());
    assert!(drain(server.post(CHAT, false)).await.contains("old"));
    cfg.providers[0].base_url = "https://example.invalid/v1/".into();
    cfg.validate().unwrap();
}

#[tokio::test]
async fn crgateway_02_conflicting_sources() {
    let a = Stub::fixed(answer("old")).await;
    let b = Stub::fixed(answer("other")).await;
    let server = Server::new(config(&[&a])).await;
    let mut cfg = config(&[&a, &b]);
    cfg.providers[1].name = "p0".into();
    cfg.providers[1].models = vec!["m2".into()];
    let targets = cfg.virtual_models.get_mut("route").unwrap();
    targets.truncate(1);
    targets[0].model = "m2".into();
    for _ in 0..2 {
        assert!(server.handle.reload(cfg.clone()).is_err());
        assert!(cfg.validate().is_err());
        cfg.providers.reverse();
    }
    cfg.providers[1].base_url = cfg.providers[0].base_url.clone();
    server.handle.reload(cfg).unwrap();
    assert!(drain(server.post(CHAT, false)).await.contains("old"));
    assert!(b.calls().is_empty());
}
