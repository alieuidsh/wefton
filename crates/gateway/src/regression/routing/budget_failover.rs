use super::*;

/// Every entry out by its provider's day limit is one refusal:
/// 403 token_limit_reached naming the limit, its number and the command
/// that raises it — never a 502, and the limit counts as reached.
#[tokio::test]
async fn money_provider_day_exhausted_returns_403_not_502() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let p0 = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let p1 = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&p0, &p1])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> = [
        ("p0".to_string(), Arc::new(SpentDay(2000)) as _),
        ("p1".to_string(), Arc::new(SpentDay(2000)) as _),
    ]
    .into_iter()
    .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "provider day exhausted must refuse, not fail over to nothing"
    );
    let text = response.text().await.unwrap();
    assert!(text.contains("token_limit_reached"), "{text}");
    assert!(text.contains("p0"), "refusal names no provider: {text}");
    assert!(text.contains("2000"), "refusal names no number: {text}");
    assert!(
        text.contains("api-route route-limits"),
        "refusal names no raising command: {text}"
    );
    assert!(text.contains("上限"), "refusal has no Chinese text: {text}");
    assert!(budget.limit_reached().is_some());
    assert!(p0.calls().is_empty() && p1.calls().is_empty());
}

/// A paid entry out by the turn limit with a free entry serving:
/// the answer is served, so no limit is reached.
#[tokio::test]
async fn money_free_fallback_serves_without_limit_reached() {
    use crate::budget::TurnBudget;
    let paid = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let free = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    // The estimate alone (~30) does not fit: the paid entry is out.
    let budget = Arc::new(TurnBudget::new(5, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert!(paid.calls().is_empty(), "a refused entry was sent");
    assert_eq!(free.calls().len(), 1);
    assert!(
        budget.limit_reached().is_none(),
        "free fallback served 200 OK, yet limit_reached is true"
    );
}

/// A 429 without usage costs nothing: the next entry still has its
/// room, with a day budget that fits exactly one full reservation.
#[tokio::test]
async fn money_429_failover_costs_nothing_and_serves() {
    use crate::budget::TurnBudget;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&limited, &good])).await;
    // No output field: the default ceiling is reserved. The day fits one
    // such reservation but not two.
    let payload =
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}]});
    let body = serde_json::to_vec(&payload).unwrap();
    let est = body.len() as u64 / 3;
    let day = Arc::new(CappedDay::new(est + crate::budget::DEFAULT_OUTPUT + 8));
    let budget = Arc::new(TurnBudget::new(u64::MAX, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "429 failover leaked its reservation and blocked the fallback"
    );
    assert_eq!(good.calls().len(), 1);
    assert_eq!(
        *day.net.lock().unwrap(),
        120,
        "the refused attempt charged the day"
    );
}

/// The day holds exactly what the serving entry reported: a 429
/// without usage leaves no tokens behind.
#[tokio::test]
async fn money_429_failover_day_count_matches_served_only() {
    use crate::budget::TurnBudget;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&limited, &good])).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(
        *day.net.lock().unwrap(),
        120,
        "429 failover leaked its reservation into the day ledger"
    );
}

/// A 307 redirect is never followed and never passed on: the next
/// entry serves instead.
#[tokio::test]
async fn money_307_fails_over_to_next_entry() {
    let redir = Stub::fixed((StatusCode::TEMPORARY_REDIRECT, "")).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&redir, &good])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "307 redirect passed through instead of failing over"
    );
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert_eq!(good.calls().len(), 1);
}

/// A lone 307 with no entry left is a 502, never a bare redirect.
#[tokio::test]
async fn money_lone_307_is_502_not_passthrough() {
    let redir = Stub::fixed((StatusCode::TEMPORARY_REDIRECT, "")).await;
    let server = Server::new(config(&[&redir])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "lone 307 passed through instead of failing closed"
    );
}

/// Some entries out by a limit and others failed: the 502 names the
/// failure and the limit too, and no limit counts as reached.
#[tokio::test]
async fn money_mixed_limit_and_failure_names_both() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let skipped = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let broken = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&skipped, &broken])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("the provider had an internal server error"),
        "failure not named: {text}"
    );
    assert!(text.contains("p0"), "limit not named: {text}");
    assert!(
        text.contains("api-route route-limits"),
        "raising command not named: {text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 502 answer must not trip limit_reached"
    );
    assert!(skipped.calls().is_empty(), "a refused entry was sent");
}

/// A limit beside an empty-body 500 is a 502, never a 403.
#[tokio::test]
async fn money_empty_body_500_with_limit_hit_returns_502_not_403() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let skipped = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let broken = Stub::fixed((StatusCode::INTERNAL_SERVER_ERROR, "")).await;
    let server = Server::new(config(&[&skipped, &broken])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "empty-body 500 with a limit beside it must be a 502, not a 403"
    );
    let text = response.text().await.unwrap();
    assert!(text.contains("p0/m out by limit"), "{text}");
    assert!(
        text.contains("p1/m failed with status 500: the provider had an internal server error"),
        "{text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 502 answer must not trip limit_reached"
    );
    assert!(skipped.calls().is_empty(), "a refused entry was sent");
}

/// A paid limit beside a free entry on 429 cooldown is a 429
/// with a Retry-After, never a 403.
#[tokio::test]
async fn money_rate_limited_free_fallback_with_limit_hit_returns_429_not_403() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let paid = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let free = Stub::serve(|call| async move {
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
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    // First request cools the free entry down with its 429.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    // Second request: paid out by its day, free on cooldown.
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "a limit beside a cooling free entry must be a 429, not a 403"
    );
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let text = response.text().await.unwrap();
    assert!(text.contains("p0/m out by limit"), "{text}");
    assert!(text.contains("p1/m cooling, retry in "), "{text}");
    assert!(
        text.contains(&format!("retry in {retry}s")),
        "Retry-After {retry} disagrees with the message: {text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 429 answer must not trip limit_reached"
    );
}

/// A 429 over a failed and a cooling candidate names each one and sets
/// Retry-After to the earliest cooldown.
#[tokio::test]
async fn money_cooling_429_sets_earliest_retry_after() {
    use axum::body::Body;
    let bad = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let limited = Stub::serve(|_| async {
        let mut res = Response::new(Body::from(r#"{"error":{"message":"slow down"}}"#));
        *res.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("60"));
        res
    })
    .await;
    let server = Server::new(config(&[&bad, &limited])).await;
    // First request cools the second entry down for 60 seconds.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .expect("a cooling candidate sets Retry-After");
    assert!((55..=60).contains(&retry), "Retry-After = {retry}");
    let text = response.text().await.unwrap();
    assert!(
        text.contains("p0/m failed with status 500: the provider had an internal server error"),
        "{text}"
    );
    assert!(
        text.contains(&format!("p1/m cooling, retry in {retry}s")),
        "{text}"
    );
}

// ---- Every doubt keeps the reservation ----
