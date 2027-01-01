use super::*;

#[test]
fn test_anthropic_error_shape() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let res = anthropic_error_response("boom", "server_error", StatusCode::BAD_GATEWAY);
        let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["type"], "error");
        assert_eq!(v["error"]["type"], "api_error");
        assert_eq!(v["error"]["message"], "boom");
    });
}

#[test]
fn test_no_eligible_refusal_is_bilingual_with_stable_code() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let res = no_eligible_upstream_response(
            ApiFormat::Openai,
            NO_ELIGIBLE_UPSTREAM_EN,
            NO_ELIGIBLE_UPSTREAM_ZH_TW,
            StatusCode::BAD_GATEWAY,
        );
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["error"]["reason"], NO_ELIGIBLE_UPSTREAM_REASON);
        assert_eq!(v["error"]["message"], NO_ELIGIBLE_UPSTREAM_EN);
        assert_eq!(v["error"]["message_zh_tw"], NO_ELIGIBLE_UPSTREAM_ZH_TW);
        let zh = v["error"]["message_zh_tw"].as_str().unwrap();
        assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()));

        let res = no_eligible_upstream_response(
            ApiFormat::Anthropic,
            "All upstream messages providers failed or are rate-limited",
            ALL_UPSTREAMS_FAILED_ZH_TW,
            StatusCode::BAD_GATEWAY,
        );
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["type"], "error");
        assert_eq!(v["error"]["reason"], NO_ELIGIBLE_UPSTREAM_REASON);
        assert_eq!(v["error"]["type"], "api_error");
        let zh = v["error"]["message_zh_tw"].as_str().unwrap();
        assert_eq!(zh, ALL_UPSTREAMS_FAILED_ZH_TW);
        assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()));
    });
}
