use super::role_pack_host_tests::run;
use super::*;

fn dead_entry(producer: &str, text: &str) -> JsonValue {
    JsonValue::Object(
        [
            ("producerAgentId".into(), JsonValue::String(producer.into())),
            ("text".into(), JsonValue::String(text.into())),
        ]
        .into(),
    )
}

fn dead_ends_rig(task_fields: Vec<(String, JsonValue)>) -> Rig {
    let rig = rig();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: task_fields.into_iter().collect(),
            },
        )
        .unwrap();
    rig
}

#[test]
fn dead_ends_move_different_agent_gets_section() {
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![
                dead_entry("prev-worker", "stuck on gate"),
                dead_entry("prev-worker", "flaky quota"),
            ]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    let head = text.find("Dead ends:").expect("section: {text}");
    let first = text.find("stuck on gate").expect("first entry: {text}");
    let second = text.find("flaky quota").expect("second entry: {text}");
    assert!(head < first && first < second, "{text}");
}

#[test]
fn dead_ends_same_agent_rework_omits_section() {
    let rig = dead_ends_rig(vec![
        ("deadEndsFrom".into(), JsonValue::String("a1".into())),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![dead_entry("prev-worker", "stuck on gate")]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    assert!(!text.contains("Dead ends"), "{text}");
}

#[test]
fn dead_ends_notes_are_complete_or_refused_before_send() {
    let entries: Vec<JsonValue> = (0..20)
        .map(|i| dead_entry("prev-worker", &format!("entry {i}")))
        .collect();
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        ("deadEnds".into(), JsonValue::Array(entries)),
    ]);
    let text = run(&rig, "run1", true);
    assert!(text.contains("Dead ends:"), "{text}");
    assert!(text.contains("entry 5 "), "{text}");
    assert!(text.contains("entry 19 "), "{text}");
    assert!(text.contains("entry 0 "), "{text}");
    let long: Vec<JsonValue> = (0..5)
        .map(|i| dead_entry("prev-worker", &format!("{i}{}", "x".repeat(1500))))
        .collect();
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        ("deadEnds".into(), JsonValue::Array(long)),
    ]);
    let mut request = step_request("human:test");
    request.run_id = Some("run1".into());
    request.write = true;
    let error = rig.session.run_host(&request).unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("turn_prompt_no_readable_folder".into())
    );
    assert!(rig.transport.sent.lock().unwrap().is_empty());
}

#[test]
fn dead_ends_empty_move_renders_none_recorded() {
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        ("deadEnds".into(), JsonValue::Array(Vec::new())),
    ]);
    let text = run(&rig, "run1", true);
    assert!(text.contains("Dead ends: none recorded"), "{text}");
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![dead_entry("a1", "mine")]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    assert!(text.contains("Dead ends: none recorded"), "{text}");
}

#[test]
fn dead_ends_field_append_only_survives_second_move() {
    let rig = dead_ends_rig(vec![
        ("deadEndsFrom".into(), JsonValue::String("worker-2".into())),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![
                dead_entry("worker-1", "first findings"),
                dead_entry("worker-2", "second-a"),
                dead_entry("worker-2", "second-b"),
            ]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    let head = text.find("Dead ends:").expect("section: {text}");
    let first = text.find("first findings").expect("move one: {text}");
    let second = text.find("second-a").expect("move two: {text}");
    let third = text.find("second-b").expect("move two: {text}");
    assert!(head < first && first < second && second < third, "{text}");
}

#[test]
fn dead_ends_sourced_entries_render_markers() {
    let sourced = |producer: &str, text: &str, source: &str, state: &str| {
        JsonValue::Object(
            [
                ("producerAgentId".into(), JsonValue::String(producer.into())),
                ("text".into(), JsonValue::String(text.into())),
                ("source".into(), JsonValue::String(source.into())),
                ("state".into(), JsonValue::String(state.into())),
            ]
            .into(),
        )
    };
    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![
                sourced("prev-worker", "gate red", "review:t1:2", "reviewed"),
                sourced("prev-worker", "BLOCKERS: quota", "report:t1", "unverified"),
                dead_entry("prev-worker", "legacy stuck"),
            ]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    assert!(
        text.contains("gate red [source: review:t1:2; reviewed]"),
        "{text}"
    );
    assert!(
        text.contains("BLOCKERS: quota [source: report:t1; unverified]"),
        "{text}"
    );
    assert!(
        text.contains("legacy stuck [unverified, no source]"),
        "{text}"
    );
}
