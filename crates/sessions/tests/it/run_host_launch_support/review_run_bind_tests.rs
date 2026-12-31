use super::role_pack_host_tests::review_rig;
use super::*;

fn opaque_run_id() -> String {
    let id = wefton_foundation::core_ids::new_id("run").unwrap();
    wefton_foundation::core_ids::opaque_id_text(&id).to_owned()
}

fn reviewer_request_without_run() -> wefton_feature_ports::sessions::SessionHostRequest {
    let mut request = step_request("human:test");
    request.run_id = None;
    request.write = false;
    request
}

fn seed_review_message(rig: &Rig, id: &str) {
    seed_review_message_with_state(rig, id, "QUEUED");
}

fn seed_review_message_with_state(rig: &Rig, id: &str, delivery_state: &str) {
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("message_id".into(), text(id)),
                    ("project_id".into(), text("p1")),
                    ("to".into(), text("a1")),
                    ("type".into(), text("REVIEW_REQUEST")),
                    ("delivery_state".into(), text(delivery_state)),
                    ("task_id".into(), text("t1")),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [
                                ("text".into(), text("assembled prompt")),
                                ("kind".into(), text("review_request")),
                                ("taskId".into(), text("t1")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn seed_queued_run(rig: &Rig, run: &str, message: &str) {
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: run.into(),
                fields: [
                    ("runId".into(), text(run)),
                    ("projectId".into(), text("p1")),
                    ("agentId".into(), text("a1")),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text(message)),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn set_delivery_state(rig: &Rig, message: &str, delivery_state: &str) {
    rig.state
        .project
        .update("messages", message, None, &mut |row| {
            row.fields.insert(
                "delivery_state".into(),
                JsonValue::String(delivery_state.into()),
            );
            Ok(None)
        })
        .unwrap();
}

#[test]
fn review_run_bind_single_pending_binds_through_run_host() {
    let rig = review_rig();
    set_delivery_state(&rig, "m1", "QUEUED");
    let run = opaque_run_id();
    rig.state
        .project
        .update("runs", "run1", None, &mut |row| {
            row.fields
                .insert("runId".into(), JsonValue::String(run.clone()));
            Ok(None)
        })
        .unwrap();
    let outcome = rig.session.run_host(&reviewer_request_without_run());
    assert!(
        outcome.is_ok(),
        "reviewer without --run-id must bind the single pending review run: {outcome:?}"
    );
    let opened = rig.transport.opened.lock().unwrap();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(
        opened[0].cancellation_ref,
        format!("session.run/{run}"),
        "the launched turn must be bound to the pending review run"
    );
    drop(opened);
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one turn sent");
    assert!(
        sent[0].text.ends_with("assembled prompt"),
        "bound review turn must deliver the request text"
    );
}

#[test]
fn review_run_bind_none_is_not_found_bilingual() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let error = rig
        .session
        .run_host(&reviewer_request_without_run())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason(&error), Some("review_run_request_none"));
    assert!(
        error.message.contains("No pending review requests"),
        "EN text missing: {}",
        error.message
    );
    assert!(
        error.message.contains("沒有待處理的審查請求"),
        "zh-TW text missing: {}",
        error.message
    );
    nothing_launched(&rig);
}

#[test]
fn review_run_bind_many_is_conflict_bilingual() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let first = opaque_run_id();
    let second = opaque_run_id();
    seed_review_message(&rig, "m_review_a");
    seed_queued_run(&rig, &first, "m_review_a");
    seed_review_message(&rig, "m_review_b");
    seed_queued_run(&rig, &second, "m_review_b");
    let error = rig
        .session
        .run_host(&reviewer_request_without_run())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("review_run_request_ambiguous"));
    assert!(
        error.message.contains("Several pending review requests"),
        "EN text missing: {}",
        error.message
    );
    assert!(
        error.message.contains("有多個待處理的審查請求"),
        "zh-TW text missing: {}",
        error.message
    );
    assert!(
        error.message.contains(&first) && error.message.contains(&second),
        "ambiguous runs must be listed: {}",
        error.message
    );
    assert!(
        error
            .message
            .contains("wefton session run --agent a1 --run-id"),
        "command hint missing: {}",
        error.message
    );
    nothing_launched(&rig);
}

#[test]
fn review_run_bind_stale_routed_request_is_not_a_candidate() {
    let rig = review_rig();
    set_delivery_state(&rig, "m1", "QUEUED");
    let queued = opaque_run_id();
    rig.state
        .project
        .update("runs", "run1", None, &mut |row| {
            row.fields
                .insert("runId".into(), JsonValue::String(queued.clone()));
            Ok(None)
        })
        .unwrap();
    let stale = opaque_run_id();
    seed_review_message_with_state(&rig, "m_review_stale", "ROUTED");
    seed_queued_run(&rig, &stale, "m_review_stale");
    let outcome = rig.session.run_host(&reviewer_request_without_run());
    assert!(
        outcome.is_ok(),
        "one QUEUED and one ROUTED review request must bind the QUEUED one, not refuse as ambiguous: {outcome:?}"
    );
    let opened = rig.transport.opened.lock().unwrap();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(
        opened[0].cancellation_ref,
        format!("session.run/{queued}"),
        "the launched turn must be bound to the QUEUED review run, not the ROUTED one"
    );
}

#[test]
fn review_run_bind_scan_limit_fails_closed() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    for index in 0..1025 {
        seed_queued_run(&rig, &format!("run_{index:032x}"), "m1");
    }
    let error = rig
        .session
        .run_host(&reviewer_request_without_run())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("review_run_request_scan_limit"));
    nothing_launched(&rig);
}
