//! A turn whose look at what it starts with fails does not start.
use super::*;

#[test]
fn a_busy_look_at_the_start_starts_no_turn() {
    let rig = build_rig(false);
    let request = step_request("human:test");
    run_host_launch_support::busy_task_lists(true);
    let refused = rig.session.run_host(&request);
    assert!(
        matches!(&refused, Err(error) if error.details.get("reason")
            == Some(&JsonValue::String("lock_timeout".into()))),
        "{refused:?}"
    );
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    run_host_launch_support::busy_task_lists(false);
    let later = rig.session.run_host(&request);
    assert!(later.is_ok(), "{later:?}");
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
}

/// The generation the waking message was made for cannot be looked up: the
/// same, no turn.
#[test]
fn a_failed_look_at_the_generation_starts_no_turn() {
    let rig = build_rig(false);
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("assignee".into(), text("a1")),
                    ("state".into(), text("ASSIGNED")),
                ]
                .into(),
            },
        )
        .unwrap();
    // A request to finish: its generation is read from the original, which
    // the store cannot hand out just now.
    rig.state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "msg_original".into(),
                fields: [
                    ("project_id".into(), text("p1")),
                    ("task_id".into(), text("t1")),
                    ("to".into(), text("a1")),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.insert("task_id".into(), text("t1"));
            row.fields.insert(
                "body".into(),
                JsonValue::Object(
                    [
                        ("kind".into(), text("worker_completion")),
                        ("text".into(), text("finish it")),
                    ]
                    .into(),
                ),
            );
            row.fields
                .insert("correlation_id".into(), text("msg_original"));
            Ok(None)
        })
        .unwrap();
    run_host_launch_support::busy_generation_look(Some("msg_original"));
    let refused = rig.session.run_host(&step_request("human:test"));
    run_host_launch_support::busy_generation_look(None);
    assert!(
        matches!(&refused, Err(error) if error.details.get("reason")
            == Some(&JsonValue::String("lock_timeout".into()))),
        "{refused:?}"
    );
    assert!(rig.transport.sent.lock().unwrap().is_empty());
}
