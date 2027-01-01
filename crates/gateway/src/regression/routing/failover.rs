use super::*;

/// A 400 that says the request is not allowed in this form (pi sends
/// `store:false`, Gemini answers `Unknown name "store"`) is passed to the
/// client as-is and never charges the entry's circuit.
#[tokio::test]
async fn route_form_400_passes_through_without_circuit_charge() {
    let form_400 = (
        StatusCode::BAD_REQUEST,
        r#"{"error":{"message":"Unknown name \"store\": cannot bind"}}"#,
    );
    let stub = Stub::serve(move |call| async move {
        if call <= 3 {
            form_400.into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    for _ in 0..3 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let state = server.state();
    let provider = &state.providers[0];
    assert_eq!(
        *provider
            .model_health
            .get("m")
            .consecutive_failures
            .read()
            .await,
        0
    );
    assert!(matches!(
        *provider.model_health.get("m").circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    // The entry still serves: three form errors did not switch it off.
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
}

/// An unknown model (404) fails over to the next entry and closes only
/// that entry, never the whole provider.
#[tokio::test]
async fn route_unknown_model_404_fails_over_entry_scoped() {
    let missing = Stub::fixed((
        StatusCode::NOT_FOUND,
        r#"{"error":{"message":"model not found"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&missing, &good])).await;
    for _ in 0..4 {
        let body = drain(server.post("chat/completions", false)).await;
        assert!(body.contains("served"), "{body}");
    }
    // Three failures closed the entry, so the fourth request skipped it.
    assert_eq!(missing.calls().len(), 3);
    assert_eq!(good.calls().len(), 4);
    let state = server.state();
    let provider = &state.providers[0];
    // The entry's own circuit opened; the provider scope stayed healthy.
    assert!(matches!(
        *provider.model_health.get("m").circuit.read().await,
        crate::state::CircuitState::Open { .. }
    ));
    assert!(matches!(
        *provider.circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    assert_eq!(*provider.consecutive_failures.read().await, 0);
    // The next request skips the closed entry and still succeeds.
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(missing.calls().len(), 3, "closed entry was tried again");
}

/// A spent account (402) ends the use of its entry: the request fails over
/// at once, the failure counts (no rate window: the entry is asked again at
/// once), and with no entry left the answer names the spent account and what
/// a person does next. Never busy, never waited for.
#[tokio::test]
async fn route_spent_limit_402_ends_the_entry_with_its_own_sentence() {
    let spent = Stub::fixed((
        StatusCode::PAYMENT_REQUIRED,
        r#"{"error":{"message":"quota spent"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&spent, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(good.calls().len(), 1);
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(spent.calls().len(), 2, "no rate window for a spent entry");
    let provider = &server.state().providers[0];
    let health = provider.model_health.get("m");
    assert_eq!(*health.consecutive_failures.read().await, 2, "it counts");
    assert!(
        health.rate_limited_until.read().await.is_none(),
        "nobody waits for it"
    );
    assert!(matches!(
        *health.circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    // No entry left: 502 with the spent sentence and its next step, and no
    // Retry-After to wait for.
    let solo = Server::new(config(&[&spent])).await;
    let response = solo.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response.headers().get("retry-after").is_none());
    let body = response.text().await.unwrap();
    for words in [
        "p0/m account spent (status 402: the provider's account is spent: add credit or a new key, then ask again)",
        "add credit to the account or store a new key",
        "wefton api-route set --provider p0",
        "then ask again",
    ] {
        assert!(body.contains(words), "{words} in {body}");
    }
}

#[tokio::test]
async fn anthropic_credit_refusal_fails_over_to_another_entry() {
    let spent = Stub::fixed((StatusCode::BAD_REQUEST,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the API."}}"#)).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&spent, &good])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("served"));
    assert_eq!(good.calls().len(), 1);
}

#[tokio::test]
async fn ambiguous_quota_429_stays_a_temporary_hold() {
    let limited = Stub::fixed((StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details."}}"#)).await;
    let server = Server::new(config(&[&limited])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("gateway_route_busy") && !text.contains("account spent"),
        "{text}"
    );
}

/// A 429 that says the quota is exhausted ends the entry like a 402: with an
/// answer already in the turn the relay still does not wait for it.
#[tokio::test]
async fn route_spent_quota_429_ends_the_entry_without_a_wait() {
    use crate::budget::TurnBudget;
    let spent = Stub::serve(|call| async move {
        if call == 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"You exceeded your current quota, check billing","code":"insufficient_quota"}}"#,
        )
            .into_response()
    })
    .await;
    let server = Server::new(config(&[&spent])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    let start = std::time::Instant::now();
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(60),
        "no waiting in a circle"
    );
    assert!(response.headers().get("retry-after").is_none());
    assert!(budget.busy().is_none(), "never busy");
    let body = response.text().await.unwrap();
    assert!(body.contains("account spent (status 429"), "{body}");
    assert!(body.contains("api-route set --provider p0"), "{body}");
    // Asked again at once: no rate window.
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(spent.calls().len(), 3);
}

/// An error body cut at the 1 MiB read limit is told as unreadable, never
/// its beginning: the beginning can name the person's account. Both where
/// the refusal passes back as-is and where the route answers.
#[tokio::test]
async fn route_error_body_cut_at_1mib_is_unreadable() {
    for (status, wanted) in [
        (StatusCode::BAD_REQUEST, StatusCode::BAD_REQUEST),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::BAD_GATEWAY),
    ] {
        // Built by hand, the account first: a JSON map would sort its keys.
        let body = format!(
            "{{\"user_id\":\"user_made_up_account\",\"error\":{{\"message\":\"failed\"}},\"padding\":\"{}\"}}",
            "p".repeat(2 * 1024 * 1024)
        );
        let stub = Stub::fixed((status, body)).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), wanted);
        let text = response.text().await.unwrap();
        assert!(text.contains("could not be read"), "{status}: {text}");
        assert!(
            !text.contains("user_made_up_account"),
            "{status}: the account got out"
        );
    }
}

/// Tokens a failed attempt reports are kept, but the request counts once.
#[tokio::test]
async fn route_failed_attempt_usage_is_kept_and_counted_once() {
    use crate::budget::{DayLedger, TurnBudget};
    struct Open;
    impl DayLedger for Open {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            Some(u64::MAX)
        }
    }
    let flaky = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":5,"completion_tokens":7}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&flaky, &good])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(Open)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.input, 105);
    assert_eq!(totals.output, 27);
}

/// The Anthropic path fails over on an unknown model too, instead of
/// passing the 404 straight back without trying the next entry.
#[tokio::test]
async fn route_anthropic_404_fails_over_to_next_entry() {
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let missing = Stub::fixed((
        StatusCode::NOT_FOUND,
        r#"{"type":"error","error":{"type":"not_found_error","message":"model: no-such-model"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, anthropic_ok)).await;
    let mut text = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n",
    );
    for (i, stub) in [&missing, &good].iter().enumerate() {
        text.push_str(&format!(
            "[[providers]]\nname='p{i}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n",
            stub.addr
        ));
    }
    text.push_str(
        "[virtual_models]\nroute=[{provider='p0',model='m'},{provider='p1',model='m'}]\n",
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&serde_json::json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert_eq!(missing.calls().len(), 1);
    // The entry's own circuit took the failure, not the provider scope.
    let provider = &server.state().providers[0];
    assert_eq!(*provider.consecutive_failures.read().await, 0);
}

/// `store` is stripped per attempt for an upstream whose compat flag
/// refuses it, and left alone everywhere else: the strict entry's body
/// has no `store`, and the failover entry receives `store: false`.
#[tokio::test]
async fn route_store_is_stripped_only_where_refused() {
    let strict = BodyStub::failing().await;
    let plain = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n\
         [[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n\
         [providers.compat]\nsupports_store=false\n\
         [[providers]]\nname='p1'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n\
         [virtual_models]\nroute=[{{provider='p0',model='m'}},{{provider='p1',model='m'}}]\n",
        strict.addr, plain.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({
        "model": "route",
        "store": false,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 9,
    });
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = strict.bodies();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].contains("store"), "{}", seen[0]);
    let plain_seen = plain.bodies();
    assert_eq!(plain_seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_str(&plain_seen[0]).unwrap();
    assert_eq!(
        sent.get("store"),
        Some(&serde_json::Value::Bool(false)),
        "{}",
        plain_seen[0]
    );
}

/// The launch learns which entry served what: per-entry requests and
/// tokens, in the order each entry first served.
#[tokio::test]
async fn route_budget_reports_per_entry_served_totals() {
    use crate::budget::{DayLedger, TurnBudget};
    struct Open;
    impl DayLedger for Open {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            Some(u64::MAX)
        }
    }
    let flaky = Stub::serve(|call| async move {
        if call == 1 {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":{"message":"boom"}}"#,
            )
                .into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&flaky, &good])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(Open)));
    server.handle.set_budget(budget.clone());
    // First via p1 (p0 failed over), then both serve directly.
    drain(server.post("chat/completions", false)).await;
    drain(server.post("chat/completions", false)).await;
    let totals = budget.provider_totals();
    assert_eq!(totals.len(), 2);
    // p0 failed once without a report: the input it was sent stays counted, as
    // an estimate, beside what it reported when it served.
    assert_eq!(totals[0].0, ("p0".to_string(), "m".to_string()));
    assert_eq!(totals[0].1.sums.requests, 1);
    assert!(totals[0].1.sums.estimated > 0);
    assert_eq!(
        totals[0].1.sums.input,
        100 + totals[0].1.sums.estimated,
        "{totals:?}"
    );
    assert_eq!(totals[1].0, ("p1".to_string(), "m".to_string()));
    assert_eq!(totals[1].1.sums.requests, 1);
    assert_eq!(totals[1].1.sums.input, 100);
    assert_eq!(totals[1].1.sums.output, 20);
    let summed = budget.totals();
    assert_eq!(summed.requests, 2);
    assert_eq!(summed.input, 200 + totals[0].1.sums.estimated);
    assert_eq!(summed.output, 40);
}

/// Health transitions reach the launch's sink: a rate-limit wait, then
/// well again. Steady successes send nothing.
#[tokio::test]
async fn route_health_sink_notes_wait_and_recovery() {
    use crate::state::{EntryHealth, EntryState, HealthSink};
    /// One noted transition: provider, model, state, waiting-until.
    type Note = (String, Option<String>, EntryState, Option<u64>);
    #[derive(Debug, Default)]
    struct Notes {
        inner: Mutex<Vec<Note>>,
    }
    impl HealthSink for Notes {
        fn note(&self, provider: &str, model: Option<&str>, health: EntryHealth) {
            self.inner.lock().unwrap().push((
                provider.to_string(),
                model.map(str::to_string),
                health.state,
                health.until_unix,
            ));
        }
    }
    let limited = Stub::serve(|call| async move {
        if call == 1 {
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"message":"slow down"}}"#,
            )
                .into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let notes = Arc::new(Notes::default());
    let mut cfg = config(&[&limited]);
    cfg.server.rate_limit_fallback_secs = 0;
    let server = Server::new(cfg).await;
    server.handle.set_health_sink(notes.clone());
    // One 429 (the entry waits), then success again, then steady success.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    drain(server.post("chat/completions", false)).await;
    drain(server.post("chat/completions", false)).await;
    let seen = notes.inner.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].0, "p0");
    assert_eq!(seen[0].1.as_deref(), Some("m"));
    assert_eq!(seen[0].2, EntryState::Waiting);
    assert!(seen[0].3.is_some());
    assert_eq!(seen[1].2, EntryState::Well);
    assert_eq!(seen[1].3, None);
}
