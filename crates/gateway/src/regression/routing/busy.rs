use super::*;

/// OpenRouter says it with a 400: the next entry serves.
#[tokio::test]
async fn route_unknown_model_400_fails_over() {
    let missing = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&missing, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
}

/// An entry that failed so often that it rests is still named with what it
/// failed with, not only as resting.
#[tokio::test]
async fn an_entry_that_rests_is_named_with_its_failure() {
    use crate::budget::TurnBudget;
    let gone = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&gone, &limited])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    for _ in 0..5 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(gone.calls().len() < 5, "the entry rests by now");
    let busy = budget.busy().unwrap();
    assert!(busy.others.contains("cooling"), "{}", busy.others);
    assert!(
        busy.others
            .contains("the provider has no such model: fix the model name, then ask again"),
        "{}",
        busy.others
    );
    assert!(
        busy.others_zh.contains("供應商沒有此模型"),
        "{}",
        busy.others_zh
    );
}

#[tokio::test]
async fn gateway_busy_message_uses_the_bounded_retry_time() {
    let timed = Stub::serve(|_| async move {
        let mut res = (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        )
            .into_response();
        res.headers_mut().insert(
            "retry-after",
            axum::http::HeaderValue::from_static("99999999"),
        );
        res
    })
    .await;
    let server = Server::new(config(&[&timed])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let text = response.text().await.unwrap();
    assert!(text.contains("3600 seconds"), "{text}");
    assert!(!text.contains("99999999"), "{text}");
}

/// The route is busy: 429 with the first time an entry comes back. The turn's
/// owner learns which provider named a time; a served request ends it.
#[tokio::test]
async fn a_busy_route_answers_429_with_a_time_until_an_entry_serves() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    let timed = Stub::serve(|call| async move {
        if call > 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        let mut res = Response::new(Body::from(r#"{"error":{"message":"slow down"}}"#));
        *res.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        res
    })
    .await;
    let untimed = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let gone = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let server = Server::new(config(&[&gone, &timed, &untimed])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    for _ in 0..2 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], "1");
        let text = response.text().await.unwrap();
        assert!(text.contains("gateway_route_busy"), "{text}");
        let busy = budget.busy().expect("the route is busy");
        assert_eq!(busy.named, Some(1));
        assert!(busy.unnamed);
    }
    assert_eq!(timed.calls().len(), 1, "nobody is asked before the time");
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(budget.busy(), None);
}

/// After an answer the program may have acted on, a busy route is waited for in
/// the relay, as a slow answer. A time that is too far off is told at once.
#[tokio::test]
async fn a_busy_route_after_an_answer_is_waited_for_in_the_relay() {
    use crate::budget::TurnBudget;
    let stub = Stub::serve(|call| async move {
        let again = match call {
            1 | 4 => return (StatusCode::OK, CHAT_OK).into_response(),
            2 | 3 => "1",
            _ => "3600",
        };
        let mut res = (StatusCode::TOO_MANY_REQUESTS, "{}").into_response();
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static(again));
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(!budget.answered());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    let start = std::time::Instant::now();
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(
        start.elapsed() >= std::time::Duration::from_secs(2),
        "both waits"
    );
    assert_eq!(stub.calls().len(), 4);
    let start = std::time::Instant::now();
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(start.elapsed() < std::time::Duration::from_secs(60));
    assert!(budget.busy().is_some());
}

/// 429 with Retry-After: 1 for 300 seconds of a clock the test holds: after
/// an answer the relay waits it out one second at a time and answers a
/// controlled 429 at the end. The unnamed pause is never used here, so it
/// must never double (it used to double every retry and panicked at the
/// 61st: 10s times 2 to the 61st overflows).
#[tokio::test]
async fn a_named_one_second_busy_waits_300_held_seconds_without_a_panic() {
    use crate::budget::TurnBudget;
    let stub = Stub::serve(|call| async move {
        if call == 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        let mut res = (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        )
            .into_response();
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    // The request runs beside the test; the test holds its clock, paced to
    // the relay's parks: one 500 ms advance per park, exactly the relay's
    // chunk, so the clock never runs ahead of the waiter.
    let clock = server.state().busy_clock.hold();
    let task = tokio::spawn(server.post("chat/completions", false).send());
    let paced = async {
        let mut epoch = clock.park_epoch();
        loop {
            if task.is_finished() {
                break;
            }
            while !task.is_finished() && clock.park_epoch() == epoch {
                tokio::task::yield_now().await;
            }
            if task.is_finished() {
                break;
            }
            epoch = clock.park_epoch();
            clock.advance(std::time::Duration::from_millis(500));
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), paced)
        .await
        .expect("the relay keeps parking until its budget is out");
    let response = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("the turn ends within its 300 held seconds")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "1");
    assert_eq!(
        clock.elapsed(),
        std::time::Duration::from_secs(300),
        "the whole budget was waited out"
    );
    assert_eq!(stub.calls().len(), 2, "asked once, then held");
    let busy = budget.busy().expect("still a controlled hold");
    assert_eq!(busy.named, Some(1));
    assert!(!busy.unnamed);
}
