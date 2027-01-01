use super::*;

/// R4 follow-up: a stateful follow-up pinned to a failed owner answers
/// with the bilingual text like its neighbours, keeping its specific
/// lead sentence.
#[tokio::test]
async fn money_pinned_exhaustion_is_bilingual() {
    let stub = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&stub])).await;
    server.state().response_affinity.pin("responses/r1", "p0");
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route","input":"hi","previous_response_id":"r1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("holds the state for 'r1'"), "{text}");
    assert!(text.contains("gateway_no_eligible_upstream"), "{text}");
    assert!(text.contains("message_zh_tw"), "{text}");
}

/// A provider can bill unseen stored context; a turn budget cannot estimate it.
#[tokio::test]
async fn money_budget_refuses_hidden_response_and_conversation_context() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    server.state().response_affinity.pin("responses/r1", "p0");
    server
        .state()
        .response_affinity
        .pin("conversations/c1", "p0");
    for extra in [
        serde_json::json!({"previous_response_id":"r1"}),
        serde_json::json!({"conversation":"c1"}),
        serde_json::json!({"conversation":{"id":"c1"}}),
    ] {
        let mut payload =
            serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = server
            .req(Method::POST, "responses")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = response.text().await.unwrap();
        assert!(
            text.contains("full input") && text.contains("完整輸入"),
            "{text}"
        );
    }
    assert_eq!(
        stub.calls().len(),
        0,
        "no hidden context reached a provider"
    );
    let response = server.req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9, "conversation":null, "previous_response_id":null}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(stub.calls().len(), 1);
}

#[tokio::test]
async fn money_budget_refuses_unpinned_hidden_context_without_upstream_get() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({
            "model": "route",
            "input": "hello",
            "max_output_tokens": 9,
            "previous_response_id": "unpinned-r1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("full input") && text.contains("完整輸入"),
        "{text}"
    );
    assert_eq!(
        stub.calls().len(),
        0,
        "unpinned hidden context must not issue upstream GET under a token budget: {:?}",
        stub.calls()
    );
}

#[tokio::test]
async fn hidden_response_context_passes_without_a_limit_or_on_a_free_model() {
    use crate::budget::{DayLedger, TurnBudget};
    struct UnlimitedDay;
    impl DayLedger for UnlimitedDay {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            None
        }
    }
    for mode in 0..3 {
        let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
        let mut cfg = config(&[&stub]);
        if mode == 2 {
            cfg.providers[0].cost_per_mtok = Some(0.0);
        }
        let server = Server::new(cfg).await;
        if mode != 0 {
            let turn = if mode == 1 { u64::MAX } else { 100_000 };
            server
                .handle
                .set_budget(Arc::new(TurnBudget::new(turn, Arc::new(UnlimitedDay))));
        }
        server.state().response_affinity.pin("responses/r1", "p0");
        server
            .state()
            .response_affinity
            .pin("conversations/c1", "p0");
        for extra in [
            serde_json::json!({"previous_response_id":"r1"}),
            serde_json::json!({"conversation":"c1"}),
        ] {
            let mut body =
                serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let response = server
                .req(Method::POST, "responses")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "mode {mode}");
        }
        assert_eq!(stub.calls().len(), 2);
    }
}
