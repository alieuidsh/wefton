use super::*;

#[test]
fn test_responses_state_id_extraction() {
    let req =
        serde_json::json!({"previous_response_id": "resp_1", "conversation": {"id": "conv_1"}});
    let refs = |v: &Value| -> Vec<(String, StateKind)> {
        referenced_state_ids(v)
            .into_iter()
            .map(|r| (r.id, r.kind))
            .collect()
    };
    assert_eq!(
        refs(&req),
        [
            ("resp_1".to_string(), StateKind::Response),
            ("conv_1".to_string(), StateKind::Conversation)
        ]
    );
    let req = serde_json::json!({"conversation": "conv_2"});
    assert_eq!(
        refs(&req),
        [("conv_2".to_string(), StateKind::Conversation)]
    );
    assert!(referenced_state_ids(&serde_json::json!({"input": "x"})).is_empty());
    let res = serde_json::json!({"id": "resp_9", "conversation": {"id": "conv_9"}});
    let ids: Vec<(String, StateKind)> = created_state_ids(&res, StateKind::Response)
        .into_iter()
        .map(|r| (r.id, r.kind))
        .collect();
    assert_eq!(
        ids,
        [
            ("resp_9".to_string(), StateKind::Response),
            ("conv_9".to_string(), StateKind::Conversation)
        ]
    );
}

#[test]
fn test_valid_state_id_rejects_path_tricks() {
    assert!(valid_state_id("resp_abc-123"));
    for bad in ["", "resp/..", "..", "resp?x=1", "resp%2F", "a b"] {
        assert!(!valid_state_id(bad), "{bad}");
    }
}
