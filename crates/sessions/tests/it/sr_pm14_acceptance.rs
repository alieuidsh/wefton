//! ACCEPTANCE:

use crate::r8_run_host::role_pack_host_tests::{review_rig, run};
use crate::r8_run_host::{Rig, rig};
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::redact::{held_value_registry, scrub_secrets};
use wefton_session_rules::role_context::dead_ends::{
    DeadEndEntry, MAX_DEAD_END_CHARS, render_dead_ends_section,
};
use wefton_state_ports::store::{InsertRecord, StorePort};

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

fn notes_entry(text: String) -> DeadEndEntry {
    DeadEndEntry {
        producer_agent_id: "prev-worker".into(),
        text,
        source: None,
        state: None,
    }
}

#[test]
fn sr_pm14_n1_newest_dead_ends_kept_in_chronological_order() {
    // Case (a): 25 short entries -> pack shows entry 5..entry 24 chronologically,
    // omits entry 0..entry 4, ends with "... 5 more", <= 4000 chars.
    let entries: Vec<_> = (0..25).map(|i| notes_entry(format!("entry {i}"))).collect();
    let section = render_dead_ends_section(&entries, Some("prev-worker"), "a1").unwrap();
    assert!(
        section.chars().count() <= MAX_DEAD_END_CHARS,
        "section exceeded {MAX_DEAD_END_CHARS} chars: {}",
        section.chars().count()
    );
    assert!(
        section.contains("entry 5 "),
        "entry 5 must be kept: {section}"
    );
    assert!(
        section.contains("entry 24 "),
        "entry 24 must be kept: {section}"
    );
    assert!(
        !section.contains("entry 4 "),
        "older entry 4 must be omitted: {section}"
    );
    assert!(
        !section.contains("entry 0 "),
        "older entry 0 must be omitted: {section}"
    );
    let pos_5 = section.find("entry 5 ").unwrap();
    let pos_24 = section.find("entry 24 ").unwrap();
    assert!(
        pos_5 < pos_24,
        "kept entries must render in chronological order: {section}"
    );
    assert!(
        section.ends_with("... 5 more"),
        "expected omitted marker '... 5 more': {section}"
    );

    // Case (b): 5 entries of "{i}" + "x"*1500 -> pack shows entries 3 and 4
    // chronologically, does not show entry 0..2, ends "... 3 more", <= 4000 chars.
    let long: Vec<_> = (0..5)
        .map(|i| notes_entry(format!("{i}{}", "x".repeat(1500))))
        .collect();
    let section = render_dead_ends_section(&long, Some("prev-worker"), "a1").unwrap();
    assert!(
        section.chars().count() <= MAX_DEAD_END_CHARS,
        "long section exceeded {MAX_DEAD_END_CHARS} chars: {}",
        section.chars().count()
    );
    assert!(section.is_char_boundary(section.len()));
    let marker_3 = format!("3{}", "x".repeat(1500));
    let marker_4 = format!("4{}", "x".repeat(1500));
    let marker_0 = format!("0{}", "x".repeat(1500));
    assert!(section.contains(&marker_3), "entry 3 must be kept");
    assert!(section.contains(&marker_4), "entry 4 must be kept");
    assert!(!section.contains(&marker_0), "entry 0 must be omitted");
    assert!(
        section.find(&marker_3).unwrap() < section.find(&marker_4).unwrap(),
        "entry 3 must render before entry 4"
    );
    assert!(
        section.ends_with("... 3 more"),
        "expected omitted marker '... 3 more'"
    );
}

#[test]
fn sr_pm14_n3_pack_scrubs_secrets_defensively_while_keeping_context() {
    let secret = "sk\x2dpack-render-sentinel-5566778899";
    let raw = format!("BLOCKERS: upstream refused api_key={secret} on staging");
    assert!(!scrub_secrets(&raw, &held_value_registry()).contains(secret));

    let rig = dead_ends_rig(vec![
        (
            "deadEndsFrom".into(),
            JsonValue::String("prev-worker".into()),
        ),
        (
            "deadEnds".into(),
            JsonValue::Array(vec![dead_entry("prev-worker", &raw)]),
        ),
    ]);
    let text = run(&rig, "run1", true);
    assert!(
        !text.contains(secret),
        "worker pack leaked secret verbatim: {text}"
    );
    assert!(
        text.contains("BLOCKERS: upstream refused") && text.contains("on staging"),
        "worker pack lost non-secret context: {text}"
    );
}

#[test]
fn sr_pm14_r3_r4_reviewer_and_same_agent_never_receive_dead_ends() {
    // Reviewer never receives worker dead ends even when present on task.
    let reviewer = review_rig();
    reviewer
        .state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("deadEndsFrom".into(), JsonValue::String("engineer1".into()));
            row.fields.insert(
                "deadEnds".into(),
                JsonValue::Array(vec![dead_entry("engineer1", "worker dead end secret")]),
            );
            Ok(None)
        })
        .unwrap();
    let reviewer_text = run(&reviewer, "run1", false);
    assert!(
        !reviewer_text.contains("Dead ends"),
        "reviewer pack must never include Dead ends: {reviewer_text}"
    );
    assert!(
        !reviewer_text.contains("worker dead end secret"),
        "reviewer pack leaked dead end text: {reviewer_text}"
    );

    // First-time seat (no deadEndsFrom) gets no Dead ends section.
    let first_seat = dead_ends_rig(vec![]);
    let first_text = run(&first_seat, "run1", true);
    assert!(
        !first_text.contains("Dead ends"),
        "first-time seat must not include Dead ends: {first_text}"
    );
}

#[test]
fn pmg26_handoff_turn_marker() {
    let entries = [notes_entry("ok".into()), notes_entry("x".repeat(3965))];
    let section = render_dead_ends_section(&entries, Some("prev-worker"), "a1").unwrap();
    assert!(section.contains("ok [unverified, no source]\n... 1 more"));
}
