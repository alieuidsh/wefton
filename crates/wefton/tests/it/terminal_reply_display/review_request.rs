//! A review request asked as a question is not listed as a reply.

use super::*;

#[test]
fn review_request_question_takes_no_reply_row_or_number() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let review = h
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT_A.into(),
            from: LEADER.into(),
            to: WORKER.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Question,
            body: [
                ("kind".into(), text("review_request")),
                ("taskId".into(), text(TASK_A1)),
                ("text".into(), text("please review")),
            ]
            .into(),
            idempotency_key: "trd-review-1".into(),
            task_id: Some(TASK_A1.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .expect("production send queues the review request")
        .message_id;
    let plain = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-review-2",
        "plain request",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    settle_terminal_direct(
        &h,
        PROJECT_A,
        WORKER,
        &review,
        "turn-review",
        "session-review",
        "review verdict text",
    );
    settle_terminal_direct(
        &h,
        PROJECT_A,
        WORKER,
        &plain,
        "turn-plain",
        "session-plain",
        "plain failure text",
    );
    let out = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["seq"], 1, "{replies:?}");
    assert_eq!(replies[0]["text"], "plain failure text", "{replies:?}");
}
