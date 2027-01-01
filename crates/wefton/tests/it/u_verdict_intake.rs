#[path = "verdict_intake/mod.rs"]
mod harness;
#[path = "verdict_intake/reply_retention.rs"]
mod reply_retention;
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;

use harness::*;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_contracts::stall_zero::{ADMISSION_MAX_MS, DispatchOrigin, DispatchPhase, DispatchV1};
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::stall_zero::{DispatchLedger, REVIEW_CLARIFICATIONS, WAKE_OBLIGATIONS};
use wefton_state_ports::store::StoredRecord;

#[path = "rootfail_early_end.rs"]
mod rootfail_early_end;
#[test]
fn review_settlement_resumes_vendor_exit_in_the_same_thread_once() {
    let rig = build_rig("review resumes after app-server exit", &standard_fixture());
    *rig.transport.exit_next.lock().unwrap() = true;
    let _ = rig
        .session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap_err();
    let corrections = messages_with_kind(&rig, "verdict_correction");
    assert_eq!(corrections.len(), 1);
    assert!(task_reviews(&rig).is_empty());
    let notices = project_store(&rig)
        .list("messages", &|row| {
            message_body(row).get("reason") == Some(&text("review_resuming"))
        })
        .unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].fields.get("type"), Some(&text("INFO")));
    let note = message_body(&notices[0]);
    assert!(matches!(note.get("text"), Some(JsonValue::String(text))
        if text.contains("Exit code 42") && text.contains("scheduled to resume once")
            && text.contains("admission may refuse") && text.contains("可能拒絕")));
    prepare_turn(&rig, REVIEWER, "run2", "");
    *rig.transport.exit_next.lock().unwrap() = true;
    let _ = rig
        .session
        .run_host(&step_request(REVIEWER, "run2"))
        .unwrap_err();
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 2, "continuation must reach the runtime");
    assert_eq!(sent[0].runtime_session_id, sent[1].runtime_session_id);
    drop(sent);
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert!(
        !project_store(&rig)
            .list("messages", &|row| {
                let body = message_body(row);
                matches!(body.get("text"), Some(JsonValue::String(text))
            if text.contains("Exit code 42") && text.contains("app-server fixture exit"))
            })
            .unwrap()
            .is_empty()
    );
}

#[test]
fn late_part_answer_is_kept_as_note_and_reported_once() {
    let rig = build_rig("late part answer", &standard_fixture());
    let store = project_store(&rig);
    store
        .update("tasks", TASK, None, &mut |task| {
            let copy = task.fields["reviewCopy"].clone();
            task.fields.insert("reviewPartsRevision".into(), noun(1));
            task.fields.insert(
                "reviewParts".into(),
                JsonValue::Object(
                    [(
                        "p1".into(),
                        JsonValue::Object(
                            [
                                ("area".into(), text("docs")),
                                ("reviewer".into(), text(REVIEWER)),
                                ("request".into(), text(REQ)),
                                ("copy".into(), copy),
                            ]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            task.fields.insert(
                "reviewPartVerdicts".into(),
                JsonValue::Object(
                    [(
                        "p1".into(),
                        JsonValue::Object(
                            [
                                ("verdict".into(), text("PASS")),
                                ("summary".into(), text("adopted")),
                                ("reviewer".into(), text(REVIEWER)),
                                ("request".into(), text(REQ)),
                            ]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    store
        .update("messages", REQ, None, &mut |message| {
            let JsonValue::Object(body) = message.fields.get_mut("body").unwrap() else {
                panic!()
            };
            body.insert("reviewPart".into(), text("p1"));
            Ok(None)
        })
        .unwrap();
    let state = rig.state.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        let store = state.project_store(PROJECT).unwrap();
        let task = store.get("tasks", TASK).unwrap().unwrap();
        let evidence = task.fields["reviewPartVerdicts"].clone();
        store
            .insert(
                "review-records",
                &wefton_state_ports::store::InsertRecord {
                    id: "historical-part-review".into(),
                    fields: [("partEvidence".into(), evidence)].into(),
                },
            )
            .unwrap();
        store
            .update("tasks", TASK, None, &mut |task| {
                task.fields.insert("reportRevision".into(), noun(2));
                task.fields.remove("reviewPartVerdicts");
                task.fields.remove("reviewParts");
                Ok(None)
            })
            .unwrap();
    }));
    prepare_turn(&rig, REVIEWER, "run1", "VERDICT FAIL: my later answer");
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let notes = store.list("review-part-notes", &|_| true).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].fields.get("text"),
        Some(&text("VERDICT FAIL: my later answer"))
    );
    assert_eq!(notes[0].fields.get("part"), Some(&text("p1")));
    assert!(task_reviews(&rig).is_empty());
    assert_eq!(messages_with_kind(&rig, "review_part_late").len(), 1);
}
#[test]
fn fail_verdict_records_once_and_routes_rework() {
    let rig = build_rig("a1 fail", &standard_fixture());
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {TASK}: missing checks"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(task_state(&rig), "IN_PROGRESS");
    assert_eq!(rework_round(&rig), Some(1));
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "one review recorded: {reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "FAIL");
    let rework = messages_with_kind(&rig, "rework_request");
    assert_eq!(rework.len(), 1, "one rework QUESTION queued");
    assert_eq!(rework[0].fields.get("to"), Some(&text(WORKER)));
    let audits = intake_audits(&rig);
    assert_eq!(audits.len(), 1, "one verdict intake audit");
    assert_eq!(audit_outcome(&audits[0]), "recorded");
}

#[test]
fn dependson_review_record_refuses_a_task_held_by_its_predecessor() {
    let rig = build_rig("held verdict", &standard_fixture());
    let store = project_store(&rig);
    let set_state = |state| {
        store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("state".into(), text(state));
                row.fields.insert(
                    "dependencies".into(),
                    JsonValue::Array(vec![text("task_unpromoted")]),
                );
                Ok(None)
            })
            .unwrap();
    };
    let record = || {
        rig.review.coordinator.record_review(
            TASK,
            "agent:rev1",
            REVIEWER,
            "FAIL",
            Some("missing checks"),
            Some(REQ),
        )
    };

    set_state("PENDING");
    let before = task_row(&rig);
    let error = record().unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("task_dependencies_held"))
    );
    assert_eq!(task_row(&rig).fields, before.fields);
    assert!(task_reviews(&rig).is_empty());
    assert!(messages_with_kind(&rig, "rework_request").is_empty());

    set_state("REPORTED");
    record().unwrap();
    assert_eq!(task_state(&rig), "IN_PROGRESS");
    assert_eq!(task_reviews(&rig).len(), 1);
    assert_eq!(messages_with_kind(&rig, "rework_request").len(), 1);
}

/// The notices about a verdict that could not be recorded.
#[cfg(feature = "test-runtime")]
fn unrecorded_notices(rig: &Rig) -> Vec<String> {
    messages_with_kind(rig, "review_no_verdict")
        .into_iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// A FAIL whose loop step fails `failures` times. The turn ends well, nothing
/// of the verdict is recorded, and the reply is kept.
#[cfg(feature = "test-runtime")]
fn rig_with_failing_loop(tag: &str, failures: u32) -> Rig {
    let rig = build_rig_hooked(
        tag,
        &standard_fixture(),
        wefton_review::review::loop_sync_hooks::LoopSyncTestHooks {
            failures: std::sync::Arc::new(failures.into()),
            ..Default::default()
        },
    );
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {TASK}: missing checks"),
    );
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_ok(), "the kept turn succeeds: {outcome:?}");
    rig
}

#[cfg(feature = "test-runtime")]
fn kept_replies(rig: &Rig) -> Vec<StoredRecord> {
    project_store(rig).list("turn-intents", &|_| true).unwrap()
}

/// The runner's next look at the kept replies.
#[cfg(feature = "test-runtime")]
fn look_again(rig: &Rig, after_ms: u64) {
    rig.clock
        .millis
        .fetch_add(after_ms, std::sync::atomic::Ordering::SeqCst);
    rig.session.register_pending_reports(PROJECT).unwrap();
}

// One try of a kept reply is four calls with pauses (`retried`).
#[cfg(feature = "test-runtime")]
const CALLS_PER_TRY: u32 = 4;

#[cfg(feature = "test-runtime")]
#[test]
fn a_verdict_whose_loop_fails_twice_is_recorded_by_itself() {
    let rig = rig_with_failing_loop("a1 loop fails twice", 2 * CALLS_PER_TRY);
    assert!(task_reviews(&rig).is_empty(), "no verdict without its loop");
    assert_eq!(task_state(&rig), "REPORTED");
    assert!(messages_with_kind(&rig, "rework_request").is_empty());
    assert_eq!(kept_replies(&rig).len(), 1, "the reply is kept");

    look_again(&rig, 60_000);
    assert!(task_reviews(&rig).is_empty(), "the second try fails too");
    assert_eq!(kept_replies(&rig).len(), 1);

    look_again(&rig, 60_000);
    assert_eq!(task_reviews(&rig).len(), 1, "the third try records it");
    assert_eq!(task_state(&rig), "IN_PROGRESS");
    assert_eq!(rework_round(&rig), Some(1));
    assert_eq!(messages_with_kind(&rig, "rework_request").len(), 1);
    assert!(kept_replies(&rig).is_empty(), "the kept reply goes last");
    assert!(unrecorded_notices(&rig).is_empty(), "nobody was asked");
}

#[cfg(feature = "test-runtime")]
#[test]
fn a_verdict_whose_loop_always_fails_is_told_once_and_can_still_be_recorded() {
    let rig = rig_with_failing_loop("a1 loop always fails", 3 * CALLS_PER_TRY + 1);
    look_again(&rig, 60_000);
    assert!(unrecorded_notices(&rig).is_empty(), "two failures");
    look_again(&rig, 60_000);
    let told = unrecorded_notices(&rig);
    assert_eq!(told.len(), 1, "the third failure: {told:?}");
    assert!(
        told[0].contains("loop_sync_failpoint")
            && told[0].contains("loop sync failpoint after the recorded verdict"),
        "the real reason: {told:?}"
    );
    assert!(!told[0].contains("wefton review record"), "{told:?}");
    assert!(!told[0].contains("BLOCKER"), "{told:?}");
    assert_eq!(
        messages_with_kind(&rig, "review_no_verdict")[0].fields["type"],
        text("INFO")
    );
    for _ in 0..3 {
        look_again(&rig, 60_000);
    }
    assert_eq!(unrecorded_notices(&rig).len(), 1, "told once");
    assert!(task_reviews(&rig).is_empty());
    assert_eq!(kept_replies(&rig).len(), 1, "still kept");

    // The cause is gone (the last planted failure falls in this try).
    look_again(&rig, 3_600_000);
    assert_eq!(task_reviews(&rig).len(), 1);
    assert_eq!(messages_with_kind(&rig, "rework_request").len(), 1);
    assert!(kept_replies(&rig).is_empty());
    assert_eq!(unrecorded_notices(&rig).len(), 1);
}

#[test]
fn pass_verdict_records_and_delivers_with_review_plan() {
    let fixture = ReviewFixture {
        review_plan: true,
        ..standard_fixture()
    };
    let rig = build_rig("a2 pass", &fixture);
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT PASS {TASK}: clean"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(task_state(&rig), "REPORTED");
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "one review recorded: {reviews:?}");
    assert!(
        matches!(&reviews[0], JsonValue::Object(review) if review.get("entrySource") == Some(&text("runner")))
    );
    assert_eq!(review_verdict(&reviews[0]), "PASS");
    let delivered: Vec<StoredRecord> = project_store(&rig)
        .list("messages", &|row| {
            row.fields.get("to") == Some(&text(LEADER))
                && row.fields.get("from") == Some(&text("system:wefton"))
                && matches!(&row.fields.get("body"), Some(JsonValue::Object(body)) if matches!(body.get("text"), Some(JsonValue::String(text)) if text.contains("Review: PASS by rev1")))
        })
        .unwrap();
    assert_eq!(
        delivered.len(),
        1,
        "after_verdict INFO reaches the lease holder"
    );
    assert!(wefton_feature_ports::messages::report_delivery(&task_row(&rig).fields, 1).is_some());
    let audits = intake_audits(&rig);
    assert_eq!(audits.len(), 1, "one verdict intake audit");
    assert_eq!(audit_outcome(&audits[0]), "recorded");
}

#[test]
fn a_later_fail_without_finding_rows_is_asked_once_and_stays_fail() {
    later_fail_is_asked_once_and_stays("a7 rows", "still wrong", "no finding row");
}

/// The short row the old role text showed: `must`, but no IMPACT and no proof.
/// It was counted as a PASS.
#[test]
fn a_later_fail_whose_must_row_lacks_a_word_is_asked_once_and_stays_fail() {
    later_fail_is_asked_once_and_stays(
        "a7 words",
        "still wrong\nFinding: src/a.rs:3 | must | the limit is not kept | why | case | fix",
        "src/a.rs:3: no IMPACT",
    );
}

fn later_fail_is_asked_once_and_stays(name: &str, reason: &str, missing: &str) {
    let rig = build_rig(name, &standard_fixture());
    let request = messages_with_kind(&rig, "review_request").remove(0);
    project_store(&rig)
        .update("messages", &request.id, None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "converge".into(),
                    JsonValue::Object(
                        [("round".into(), noun(2)), ("rule".into(), text("serious"))].into(),
                    ),
                );
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {TASK}: {reason}"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "nothing recorded yet");
    let asked = messages_with_kind(&rig, "verdict_correction");
    assert_eq!(asked.len(), 1);
    let body = format!("{:?}", asked[0].fields["body"]);
    assert!(
        body.contains("Finding: <file:line>") && body.contains(missing),
        "{body}"
    );
    prepare_turn(
        &rig,
        REVIEWER,
        "run2",
        &format!("VERDICT FAIL {TASK}: {reason}"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "FAIL");
    assert_eq!(task_state(&rig), "IN_PROGRESS");
}

#[test]
fn missing_verdict_queues_correction_then_records_fix() {
    // A completed turn without a verdict is asked once for that line.
    let rig = build_rig("a3 correction", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "findings only, no verdict");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "no review recorded");
    assert_eq!(task_state(&rig), "REPORTED");
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no escalation before the reviewer was asked"
    );
    // Language ruling: the correction goes to a model reviewer,
    // so its text is English only and names this task with the template.
    let corrections = messages_with_kind(&rig, "verdict_correction");
    let body = message_body(&corrections[0]);
    assert_eq!(body.get("kind"), Some(&text("verdict_correction")));
    match body.get("text") {
        Some(JsonValue::String(text)) => {
            assert!(text.contains(TASK), "names this task: {text}");
            assert!(
                text.contains("VERDICT PASS: <reason>"),
                "no id to copy: {text}"
            );
            assert!(
                !text.contains("缺少"),
                "correction is English-only, the reviewer is a model: {text}"
            );
        }
        other => panic!("correction has no text: {other:?}"),
    }
    let audits = correction_audits(&rig);
    assert_eq!(audits.len(), 1, "one correction audit");
    assert_eq!(audit_outcome(&audits[0]), "queued");

    prepare_turn(&rig, REVIEWER, "run2", &format!("VERDICT PASS {TASK}: ok"));
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "fixed verdict recorded: {reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "PASS");
    let audits = correction_audits(&rig);
    assert_eq!(audits.len(), 2, "asked then fixed");
    assert_eq!(audit_outcome(&audits[1]), "fixed");
    let intakes = intake_audits(&rig);
    assert_eq!(intakes.len(), 1, "only the valid turn audits intake");
    assert_eq!(audit_outcome(&intakes[0]), "recorded");
}

#[test]
fn two_misses_send_one_blocker_and_third_run_is_silent() {
    // Asked once; the second miss with no other vendor tells the leader, once.
    let rig = build_rig("a4 nomiss", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "no verdict here");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    prepare_turn(&rig, REVIEWER, "run2", "still nothing");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "no review recorded");
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    let blockers = messages_with_kind(&rig, "review_no_verdict");
    assert_eq!(blockers.len(), 1, "exactly one BLOCKER");
    assert_eq!(blockers[0].fields.get("to"), Some(&text("agent:lead1")));
    assert_eq!(
        blockers[0].fields.get("type"),
        Some(&text("BLOCKER")),
        "a BLOCKER, not a QUESTION"
    );
    assert_eq!(
        message_body(&blockers[0]).get("reason"),
        Some(&text("review_vendor_exhausted"))
    );
    let audits = correction_audits(&rig);
    assert_eq!(audits.len(), 2, "asked, then exhausted");
    assert_eq!(audit_outcome(&audits[1]), "no_verdict");

    let sent_before = rig.messages.sent.lock().unwrap().len();
    let messages_before = project_store(&rig)
        .list("messages", &|_| true)
        .unwrap()
        .len();
    prepare_turn(&rig, REVIEWER, "run3", "nothing again");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run3"))
            .is_ok()
    );
    assert_eq!(
        rig.messages.sent.lock().unwrap().len(),
        sent_before,
        "the third miss sends nothing new"
    );
    assert_eq!(
        project_store(&rig)
            .list("messages", &|_| true)
            .unwrap()
            .len(),
        messages_before,
        "no new message rows on the third miss"
    );
    assert_eq!(
        messages_with_kind(&rig, "review_no_verdict").len(),
        1,
        "still exactly one BLOCKER"
    );
}

#[test]
fn verdict_for_another_task_is_invalid() {
    let rig = build_rig("a5 wrongtask", &standard_fixture());
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {OTHER_TASK}: other work"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(
        task_reviews(&rig).is_empty(),
        "recorded against neither task"
    );
    assert_eq!(task_state(&rig), "REPORTED");
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no escalation before the reviewer was asked"
    );
    assert!(
        intake_audits(&rig).is_empty(),
        "no intake audit without a valid verdict"
    );
}

#[test]
fn recorded_verdict_is_not_recorded_twice() {
    let rig = build_rig("a6 duplicate", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", &format!("VERDICT FAIL {TASK}: ok"));
    script_self_record(&rig, "fail");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "no second review for the same request"
    );
    assert_eq!(rework_round(&rig), Some(1), "reworkRound unchanged");
    assert!(intake_audits(&rig).is_empty(), "no duplicate intake");
}

#[test]
fn a_question_nobody_can_be_asked_gets_the_verdict_line_request() {
    let rig = build_rig("a7 question", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "QUESTION: where is the log?");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "no review recorded");
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no blocker before the reviewer was asked"
    );
    assert!(intake_audits(&rig).is_empty(), "no intake audit");
}

#[test]
fn question_reply_is_asked_again_once_then_no_verdict() {
    // Nobody can be asked here (no stall-zero host), so the question without
    // a verdict is a miss: asked again once, then the no-verdict state.
    let rig = build_rig("a7b question-asked-again", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "QUESTION: where is the log?");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "no review recorded");
    let corrections = messages_with_kind(&rig, "verdict_correction");
    assert_eq!(corrections.len(), 1, "one correction QUESTION queued");
    assert_eq!(corrections[0].fields.get("to"), Some(&text(REVIEWER)));
    let attempt = project_store(&rig)
        .get("verdict-attempts", REQ)
        .unwrap()
        .expect("first miss is recorded durably");
    assert_eq!(
        attempt.fields.get("misses"),
        Some(&noun(1)),
        "one miss so far"
    );
    prepare_turn(
        &rig,
        REVIEWER,
        "run2",
        "QUESTION: still waiting for the log path",
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty(), "still no review recorded");
    assert_eq!(
        messages_with_kind(&rig, "verdict_correction").len(),
        1,
        "asked again exactly once"
    );
    let blockers = messages_with_kind(&rig, "review_no_verdict");
    assert_eq!(blockers.len(), 1, "exactly one BLOCKER");
    match message_body(&blockers[0]).get("text") {
        Some(JsonValue::String(text)) => {
            assert!(text.contains(TASK), "names this task: {text}");
            assert!(
                text.contains("question"),
                "names the question cause: {text}"
            );
            assert!(text.contains("審查"), "blocker is bilingual: {text}");
            assert!(
                text.contains("wefton agent ask") && text.contains("wefton review assign"),
                "{text}"
            );
            assert!(text.contains(REQ) && text.contains(REVIEWER), "{text}");
            assert!(!text.contains("review record"), "{text}");
        }
        other => panic!("blocker has no text: {other:?}"),
    }
}

#[test]
fn question_put_to_the_leader_waits_for_the_answer_then_records() {
    // The question can be put to the leader (stall-zero host): the review
    // waits for the answer with no correction, no miss and no rotation, and
    // when the answer comes the same reviewer goes on in the same generation.
    let fixture = ReviewFixture {
        stall_zero: true,
        ..standard_fixture()
    };
    let rig = build_rig("a7c question-waits", &fixture);
    prepare_turn(&rig, REVIEWER, "run1", "QUESTION: where is the log?");
    // The stall-zero dispatch only serves the requester, so the leader runs it.
    let mut asked = step_request(REVIEWER, "run1");
    asked.actor = Some(format!("agent:{LEADER}"));
    assert!(rig.session.run_host(&asked).is_ok());
    assert!(task_reviews(&rig).is_empty(), "no review recorded yet");
    assert!(
        messages_with_kind(&rig, "verdict_correction").is_empty(),
        "no correction while the review waits"
    );
    assert!(
        project_store(&rig)
            .get("verdict-attempts", REQ)
            .unwrap()
            .is_none(),
        "no miss counted while the review waits"
    );
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no blocker while the review waits"
    );
    assert!(
        rotation_audits(&rig).is_empty(),
        "no rotation while waiting"
    );
    assert!(intake_audits(&rig).is_empty(), "no intake audit yet");
    let question_id = format!("review-question:{REQ}");
    project_store(&rig)
        .get(REVIEW_CLARIFICATIONS, &question_id)
        .unwrap()
        .expect("the question is published for the leader");
    project_store(&rig)
        .get(WAKE_OBLIGATIONS, &question_id)
        .unwrap()
        .expect("the leader is woken for the question");
    // The leader answers; the same reviewer goes on in the same generation.
    rig.messages
        .send(&EnvelopeInput {
            project_id: PROJECT.into(),
            from: format!("agent:{LEADER}"),
            to: REVIEWER.into(),
            message_type: MessageType::Info,
            body: [
                ("text".into(), text("the log is at /tmp/review.log")),
                ("kind".into(), text("answer")),
            ]
            .into(),
            idempotency_key: "leader-answer-1".into(),
            task_id: Some(TASK.into()),
            thread_id: None,
            correlation_id: Some(question_id),
            priority: None,
            response_required: Some(false),
            message_id: None,
            context_policy: None,
        })
        .unwrap();
    // The answer re-dispatches the reviewer for its next turn on the same
    // request; the first turn's dispatch belongs to the first turn's run.
    let now = rig.clock.millis.load(std::sync::atomic::Ordering::SeqCst);
    DispatchLedger::new(project_store(&rig), PROJECT)
        .reserve(
            DispatchV1 {
                project: PROJECT.into(),
                dispatch_id: "review-wake:run2".into(),
                request_id: "review-wake:run2".into(),
                intent_digest: "review-wake:run2".into(),
                requester: format!("agent:{LEADER}"),
                target: REVIEWER.into(),
                task_id: Some(TASK.into()),
                message_id: Some(REQ.into()),
                run_id: Some("run2".into()),
                model: None,
                effort: None,
                parent_id: None,
                origin: DispatchOrigin::Review,
                grant_requirement: None,
                created_at: now,
                admit_by: now.saturating_add(ADMISSION_MAX_MS),
                generation: 1,
                phase: DispatchPhase::Queued,
            },
            Vec::new(),
        )
        .unwrap();
    prepare_turn(
        &rig,
        REVIEWER,
        "run2",
        &format!("VERDICT PASS {TASK}: log checked, clean"),
    );
    let mut verdict_turn = step_request(REVIEWER, "run2");
    verdict_turn.actor = Some(format!("agent:{LEADER}"));
    assert!(rig.session.run_host(&verdict_turn).is_ok());
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "the verdict is registered: {reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "PASS");
    match &reviews[0] {
        JsonValue::Object(entry) => {
            assert_eq!(
                entry.get("reviewerAgentId"),
                Some(&text(REVIEWER)),
                "the same reviewer goes on"
            );
            assert_eq!(
                entry.get("reportRevision"),
                Some(&noun(1)),
                "in the same generation"
            );
        }
        other => panic!("review is not an object: {other:?}"),
    }
    assert_eq!(
        task_row(&rig).fields.get("reviewRequestMessageId"),
        Some(&text(REQ)),
        "the assignment never moved to another request"
    );
    assert!(
        messages_with_kind(&rig, "verdict_correction").is_empty(),
        "zero corrections"
    );
    assert!(
        project_store(&rig)
            .get("verdict-attempts", REQ)
            .unwrap()
            .is_none(),
        "zero misses"
    );
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no blocker"
    );
    assert_eq!(
        task_row(&rig).fields.get("reviewerAgentId"),
        Some(&text(REVIEWER)),
        "the review never left its reviewer"
    );
}

#[test]
fn pass_summary_finding_row_is_kept_in_the_ledger() {
    let fixture = ReviewFixture {
        review_plan: true,
        ..standard_fixture()
    };
    let rig = build_rig("b1 finding-kept", &fixture);
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!(
            "VERDICT PASS {TASK}: clean\nFinding: a.txt:12 | should | what: temp dir under repo | why: fails read-only checkouts | case: PermissionError | fix: use system temp | CHECK unittest | REPRO run suite read-only | ROOT_CAUSE dir set | BASELINE none | RESULT errors | METHOD reproduced | REFS SPEC"
        ),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "one review recorded: {reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "PASS");
    let events = project_store(&rig)
        .list("quality_events", &|row| {
            row.fields.get("task_id") == Some(&text(TASK))
        })
        .unwrap();
    assert_eq!(events.len(), 1, "one ledger event: {}", events.len());
    assert_eq!(
        events[0].fields.get("finding_count"),
        Some(&noun(1)),
        "the should remark is kept"
    );
    match events[0].fields.get("findings") {
        Some(JsonValue::Array(items)) => {
            assert_eq!(items.len(), 1);
            let JsonValue::Object(item) = &items[0] else {
                panic!("finding is not an object: {:?}", items[0]);
            };
            assert_eq!(
                item.get("location"),
                Some(&text("a.txt:12")),
                "location kept: {item:?}"
            );
            assert_eq!(
                item.get("severity"),
                Some(&text("non-blocking")),
                "a should is no blocker: {item:?}"
            );
        }
        other => panic!("ledger event has no findings: {other:?}"),
    }
}

#[test]
fn non_reviewer_verdict_line_is_ignored() {
    let fixture = ReviewFixture {
        runs_for_reviewer: false,
        ..standard_fixture()
    };
    let rig = build_rig("a8 nonreviewer", &fixture);
    prepare_turn(&rig, WORKER, "run1", &format!("VERDICT PASS {TASK}: hi"));
    assert!(rig.session.run_host(&step_request(WORKER, "run1")).is_ok());
    assert!(task_reviews(&rig).is_empty(), "no review recorded");
    assert!(
        messages_with_kind(&rig, "verdict_correction").is_empty(),
        "no correction for a worker"
    );
    assert!(
        messages_with_kind(&rig, "review_no_verdict").is_empty(),
        "no blocker for a worker"
    );
    assert!(intake_audits(&rig).is_empty(), "no intake audit");
    assert!(correction_audits(&rig).is_empty(), "no correction audit");
}

#[test]
fn blocker_falls_back_to_the_task_creator() {
    let fixture = ReviewFixture {
        request_from: None,
        ..standard_fixture()
    };
    let rig = build_rig("a9 fallback", &fixture);
    prepare_turn(&rig, REVIEWER, "run1", "no verdict here");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    prepare_turn(&rig, REVIEWER, "run2", "still nothing");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    let blockers = messages_with_kind(&rig, "review_no_verdict");
    assert_eq!(blockers.len(), 1, "exactly one BLOCKER");
    assert_eq!(
        blockers[0].fields.get("to"),
        Some(&text("agent:lead1")),
        "blocker falls back to the task creator"
    );
}

#[test]
fn correction_reply_survives_unclosed_original_fence() {
    let rig = build_rig("unclosed fence", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "findings\n```\nunfinished example");
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    prepare_turn(&rig, REVIEWER, "run2", &format!("VERDICT PASS {TASK}: ok"));
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "correction verdict is recorded"
    );
}

fn script_self_record(rig: &Rig, variant: &'static str) {
    let review = rig.review.clone();
    let state = rig.state.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        let store = state.project_store(PROJECT).unwrap();
        let reviewer = if variant == "reviewer" {
            "other"
        } else {
            REVIEWER
        };
        if variant == "reviewer" {
            put(
                store,
                "agents",
                "other",
                [
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("reviewer")),
                    ("runtimePluginId".into(), text(RUNTIME)),
                    ("status".into(), text("IDLE")),
                    ("vendor".into(), text("emca")),
                ]
                .into(),
            );
            store
                .update("messages", REQ, None, &mut |row| {
                    row.fields.insert("to".into(), text("other"));
                    Ok(None)
                })
                .unwrap();
            store
                .update("tasks", TASK, None, &mut |row| {
                    row.fields.insert("reviewerAgentId".into(), text("other"));
                    if let Some(JsonValue::Object(copy)) = row.fields.get_mut("reviewCopy") {
                        copy.insert("reviewerAgentId".into(), text("other"));
                    }
                    Ok(None)
                })
                .unwrap();
        }
        if variant == "round" {
            store
                .update("tasks", TASK, None, &mut |row| {
                    row.fields.insert("reworkRound".into(), noun(0));
                    Ok(None)
                })
                .unwrap();
        }
        let verdict = if variant == "fail" { "FAIL" } else { "PASS" };
        review
            .coordinator
            .record_review(
                TASK,
                &format!("agent:{reviewer}"),
                reviewer,
                verdict,
                Some("ok"),
                Some(REQ),
            )
            .unwrap();
        if variant == "reviewer" {
            store
                .update("messages", REQ, None, &mut |row| {
                    row.fields.insert("to".into(), text(REVIEWER));
                    Ok(None)
                })
                .unwrap();
            store
                .update("tasks", TASK, None, &mut |row| {
                    row.fields.insert("reviewerAgentId".into(), text(REVIEWER));
                    Ok(None)
                })
                .unwrap();
        }
        if variant == "round" {
            store
                .update("tasks", TASK, None, &mut |row| {
                    row.fields.insert("reworkRound".into(), noun(1));
                    Ok(None)
                })
                .unwrap();
        }
        assert_eq!(
            store
                .get("tasks", TASK)
                .unwrap()
                .unwrap()
                .fields
                .get("reviewCopy"),
            Some(&JsonValue::Null)
        );
    }));
}

#[test]
fn reviewer_records_mid_turn_then_settles() {
    let rig = build_rig("mid turn record", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", &format!("VERDICT PASS {TASK}: ok"));
    script_self_record(&rig, "valid");
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_ok(), "recorded verdict must settle: {outcome:?}");
    assert_eq!(task_reviews(&rig).len(), 1);
    assert!(intake_audits(&rig).is_empty());
    let audits = rig.state.audit().read_tail(200, &mut |_| {}).unwrap();
    let matching: Vec<_> = audits
        .iter()
        .filter(|event| event.action == "review.settled_after_record")
        .collect();
    assert_eq!(matching.len(), 1);
    let JsonValue::Object(data) = &matching[0].data else {
        panic!("missing settlement audit data")
    };
    assert_eq!(data.get("run_id"), Some(&text("run1")));
    let review = project_store(&rig)
        .list("review-records", &|_| true)
        .unwrap();
    assert_eq!(data.get("verdict_id"), Some(&text(&review[0].id)));
    for key in ["window_start", "window_end"] {
        assert!(matches!(data.get(key), Some(JsonValue::String(value)) if !value.is_empty()));
    }
}

#[test]
fn older_verdict_does_not_authorize_settlement() {
    let rig = build_rig("old verdict", &standard_fixture());
    let saved = task_row(&rig).fields.get("reviewCopy").cloned().unwrap();
    rig.clock
        .millis
        .store(1_000, std::sync::atomic::Ordering::SeqCst);
    rig.review
        .coordinator
        .record_review(TASK, "agent:rev1", REVIEWER, "PASS", Some("old"), Some(REQ))
        .unwrap();
    project_store(&rig)
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("reviewCopy".into(), saved.clone());
            Ok(None)
        })
        .unwrap();
    rig.clock
        .millis
        .store(10_000, std::sync::atomic::Ordering::SeqCst);
    let state = rig.state.clone();
    let clock = rig.clock.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        let copies =
            wefton_review::review_copy::review_copies(state.clone(), PROJECT.into(), clock);
        wefton_review::review_copy::expire_review_copy(
            &copies,
            TASK,
            wefton_review::review_copy::CopyRemovalReason::Verdict,
            None,
        )
        .unwrap();
    }));
    prepare_turn(&rig, REVIEWER, "run1", "finished");
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_err(), "older verdict must be refused");
    assert_eq!(task_reviews(&rig).len(), 1);
}

#[test]
fn other_reviewer_verdict_does_not_authorize_settlement() {
    let rig = build_rig("other reviewer", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "finished");
    script_self_record(&rig, "reviewer");
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_err(), "another reviewer must be refused");
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "the reviewer recorded during the turn"
    );
}

#[test]
fn previous_round_does_not_authorize_settlement() {
    let rig = build_rig("old round", &standard_fixture());
    project_store(&rig)
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("reworkRound".into(), noun(1));
            Ok(None)
        })
        .unwrap();
    prepare_turn(&rig, REVIEWER, "run1", "finished");
    script_self_record(&rig, "round");
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_err(), "another round must be refused");
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "the reviewer recorded during the turn"
    );
}

#[test]
fn agent_lock_refuses_concurrent_run_during_turn() {
    let rig = build_rig("concurrent run", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "QUESTION: where is the log?");
    let session = rig.session.clone();
    let second = std::sync::Arc::new(std::sync::Mutex::new(None));
    let result = second.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        *result.lock().unwrap() = Some(session.run_host(&step_request(REVIEWER, "run2")));
    }));
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(outcome.is_ok(), "first run settles: {outcome:?}");
    let held = second.lock().unwrap();
    let error = held
        .as_ref()
        .unwrap()
        .as_ref()
        .expect_err("concurrent run is refused");
    assert_eq!(error.details.get("reason"), Some(&text("agent_busy")));
}

#[test]
fn wrong_task_verdict_can_be_corrected() {
    let rig = build_rig("wrong task correction", &standard_fixture());
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {OTHER_TASK}: wrong"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty());
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    prepare_turn(&rig, REVIEWER, "run2", &format!("VERDICT PASS {TASK}: ok"));
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "corrected verdict must be recorded"
    );
    assert!(
        project_store(&rig)
            .get("tasks", OTHER_TASK)
            .unwrap()
            .is_none()
    );
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
}

#[test]
fn invalid_correction_sends_blocker_without_recording() {
    let rig = build_rig("invalid correction", &standard_fixture());
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {OTHER_TASK}: wrong"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    prepare_turn(
        &rig,
        REVIEWER,
        "run2",
        &format!("VERDICT PASS {OTHER_TASK}: wrong"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run2"))
            .is_ok()
    );
    assert!(task_reviews(&rig).is_empty());
    assert_eq!(messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert_eq!(messages_with_kind(&rig, "review_no_verdict").len(), 1);
}

#[path = "verdict_part_turns.rs"]
mod verdict_part_turns;

#[test]
fn thirty_findings_reach_the_worker_whole() {
    let rig = build_rig("long review", &standard_fixture());
    // About 40 KB in two scripts.
    let findings = (1..=30)
        .map(|n| {
            format!(
                "{n}. finding-{n:02} {} 問題說明{}",
                "detail ".repeat(100),
                "甲".repeat(230)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(findings.len() > 40_000);
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {TASK}: {findings}"),
    );
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let messages = messages_with_kind(&rig, "rework_request");
    assert_eq!(messages.len(), 1);
    let body = message_body(&messages[0]);
    let Some(JsonValue::String(sent)) = body.get("text") else {
        panic!("missing text")
    };
    assert!(sent.contains(&findings), "{} bytes", sent.len());
    assert_eq!(
        task_row(&rig).fields.get("lastReworkFindings"),
        Some(&text(&findings))
    );

    // The worker who repairs them gets all of them too.
    let work = tempfile_work(&rig);
    *rig.agents.work.lock().unwrap() = work.to_string_lossy().into_owned();
    project_store(&rig)
        .update("runs", "run2", None, &mut |row| {
            row.fields.insert("agentId".into(), text(WORKER));
            row.fields
                .insert("requestMessageId".into(), text(&messages[0].id));
            Ok(None)
        })
        .unwrap();
    prepare_turn(&rig, WORKER, "run2", "working on it");
    rig.session.run_host(&step_request(WORKER, "run2")).unwrap();
    let handed = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .text
        .clone();
    let inbox = work.join(".wefton-inbox");
    let whole = std::fs::read_dir(&inbox)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .any(|file| file.contains(&findings));
    assert!(whole, "no file holds all findings: {handed}");
    assert!(handed.contains(".wefton-inbox/"), "{handed}");
}

fn tempfile_work(rig: &Rig) -> std::path::PathBuf {
    let work = rig.root().join("work");
    std::fs::create_dir_all(&work).unwrap();
    work
}

/// A death at either write of a miss, then the next runner round: one miss,
/// no rotation and no word to the leader.
#[test]
fn a_death_while_a_miss_is_counted_counts_it_once() {
    for (at, write) in ["verdict-attempts", "counted-turns"]
        .into_iter()
        .enumerate()
    {
        let rig = build_rig(&format!("a3 death {at}"), &standard_fixture());
        prepare_turn(&rig, REVIEWER, "run1", "findings only, no verdict");
        let reviewer = task_row(&rig).fields.get("reviewerAgentId").cloned();
        // The write fails for good, and the turn's record outlives the
        // process: nothing removes it while the triggers stand.
        let db = rusqlite::Connection::open(project_database(&rig)).unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER died BEFORE INSERT ON records WHEN NEW.collection='{write}' \
             BEGIN SELECT RAISE(ABORT,'died'); END; \
             CREATE TRIGGER kept BEFORE DELETE ON records WHEN OLD.collection='turn-intents' \
             BEGIN SELECT RAISE(IGNORE); END;"
        ))
        .unwrap();
        let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
        db.execute_batch("DROP TRIGGER died; DROP TRIGGER kept;")
            .unwrap();
        rig.clock
            .millis
            .fetch_add(3_600_000, std::sync::atomic::Ordering::SeqCst);
        for _ in 0..2 {
            rig.session.register_pending_reports(PROJECT).unwrap();
        }
        let misses: Vec<_> = project_store(&rig)
            .list("verdict-attempts", &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| row.fields.get("misses").cloned())
            .collect();
        assert_eq!(misses, vec![noun(1)], "{write}");
        assert_eq!(
            messages_with_kind(&rig, "verdict_correction").len(),
            1,
            "{write}"
        );
        assert!(
            messages_with_kind(&rig, "review_no_verdict").is_empty(),
            "{write}"
        );
        assert_eq!(
            task_row(&rig).fields.get("reviewerAgentId").cloned(),
            reviewer,
            "{write}: no rotation"
        );
    }
}

/// The second miss with no rotation to be had: a fault at its update leaves the
/// count at one until the next round, which counts it once.
#[test]
fn a_fault_at_the_second_miss_counts_it_once() {
    // At the update, and between it and the note of the counted turn.
    for (at, fault) in [
        "BEFORE UPDATE ON records WHEN NEW.collection='verdict-attempts'",
        "BEFORE INSERT ON records WHEN NEW.collection='counted-turns'",
    ]
    .into_iter()
    .enumerate()
    {
        second_miss_with(&format!("a3 second {at}"), fault);
    }
}

#[test]
fn no_verdict_notice_already_archived_still_counts_the_miss() {
    let rig = build_rig("archived no-verdict notice", &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "no verdict here");
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let db = rusqlite::Connection::open(project_database(&rig)).unwrap();
    // With no roster available for rotation, intake records the miss itself.
    db.execute_batch(
        "INSERT INTO records (collection, id, version, body) VALUES ('agents', 'unreadable', 1, '{');",
    )
    .unwrap();
    let store = project_store(&rig);
    let key = format!("review-no-verdict:{REQ}");
    let first = std::collections::BTreeMap::from([("idempotency_key".into(), text(&key))]);
    put(store, "messages-archive", "first-no-verdict", first.clone());
    prepare_turn(&rig, REVIEWER, "run2", "still nothing");
    rig.session
        .run_host(&step_request(REVIEWER, "run2"))
        .unwrap();

    let attempt = store.get("verdict-attempts", REQ).unwrap().unwrap();
    assert_eq!(attempt.fields.get("misses"), Some(&noun(2)));
    assert!(messages_with_kind(&rig, "review_no_verdict").is_empty());
    assert_eq!(
        store
            .get("messages-archive", "first-no-verdict")
            .unwrap()
            .unwrap()
            .fields,
        first
    );
}

fn second_miss_with(tag: &str, fault: &str) {
    let rig = build_rig(tag, &standard_fixture());
    prepare_turn(&rig, REVIEWER, "run1", "no verdict here");
    let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
    let db = rusqlite::Connection::open(project_database(&rig)).unwrap();
    // A row the listing of seats cannot read: no other vendor can be chosen,
    // which leaves the count and the word to the leader to this handling.
    db.execute_batch(&format!(
        "INSERT INTO records (collection, id, version, body) VALUES ('agents', 'unreadable', 1, '{{'); \
         CREATE TRIGGER died {fault} BEGIN SELECT RAISE(ABORT,'died'); END; \
         CREATE TRIGGER kept BEFORE DELETE ON records WHEN OLD.collection='turn-intents' \
         BEGIN SELECT RAISE(IGNORE); END;"
    ))
    .unwrap();
    prepare_turn(&rig, REVIEWER, "run2", "still nothing");
    let _ = rig.session.run_host(&step_request(REVIEWER, "run2"));
    let misses = || -> Vec<JsonValue> {
        project_store(&rig)
            .list("verdict-attempts", &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| row.fields.get("misses").cloned())
            .collect()
    };
    assert_eq!(misses(), vec![noun(1)], "{fault}: neither write landed");
    db.execute_batch("DROP TRIGGER died; DROP TRIGGER kept;")
        .unwrap();
    rig.clock
        .millis
        .fetch_add(3_600_000, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..2 {
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert_eq!(misses(), vec![noun(2)]);
    assert_eq!(messages_with_kind(&rig, "review_no_verdict").len(), 1);
}

#[cfg(feature = "test-runtime")]
#[test]
fn stale_kept_verdict_is_audited_once_without_recording() {
    let rig = rig_with_failing_loop("stale kept verdict", CALLS_PER_TRY);
    assert_eq!(kept_replies(&rig).len(), 1);
    project_store(&rig)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("reportRevision".into(), noun(99));
            Ok(None)
        })
        .unwrap();
    look_again(&rig, 60_000);
    assert!(kept_replies(&rig).is_empty());
    look_again(&rig, 60_000);
    assert!(task_reviews(&rig).is_empty());
    assert!(messages_with_kind(&rig, "rework_request").is_empty());
    // The sweep retires the superseded kept reply with one keyed
    // intent.over audit (covered by over_is_read_from_the_task_row);
    // verdict intake is never reached, so nothing is recorded.
    let over: Vec<_> = rig
        .state
        .audit()
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.action == "intent.over"
                && matches!(&row.data,
                    JsonValue::Object(data) if data.get("reason")
                        == Some(&JsonValue::String("intent_review_superseded".into())))
        })
        .collect();
    assert_eq!(over.len(), 1);
}

#[cfg(feature = "test-runtime")]
#[test]
fn marker_read_error_in_verdict_intake_keeps_the_intent() {
    let rig = rig_with_failing_loop("r8 unreadable prior loop", CALLS_PER_TRY);
    let store = project_store(&rig);
    assert_eq!(kept_replies(&rig).len(), 1);
    assert!(task_reviews(&rig).is_empty());
    // The failed verdict transaction leaves no partial loop record. Put
    // an unreadable prior loop in its place to exercise the retry read.
    put(
        store,
        "review_fix_loops",
        TASK,
        [("status".into(), text("passed"))].into(),
    );
    let db = rusqlite::Connection::open(project_database(&rig)).unwrap();
    db.execute(
        "UPDATE records SET body='{' WHERE collection='review-fix-loops' AND id=?1",
        [TASK],
    )
    .unwrap();
    assert!(store.get("review_fix_loops", TASK).is_err());
    look_again(&rig, 60_000);
    assert_eq!(
        kept_replies(&rig).len(),
        1,
        "an unreadable loop must leave the verdict intent for retry"
    );
    assert!(task_reviews(&rig).is_empty());
    let outcomes: Vec<String> = intake_audits(&rig).iter().map(audit_outcome).collect();
    assert!(
        !outcomes.iter().any(|o| o == "binding_unconfirmed"),
        "{outcomes:?}"
    );
    db.execute(
        "DELETE FROM records WHERE collection='review-fix-loops' AND id=?1",
        [TASK],
    )
    .unwrap();
    look_again(&rig, 60_000);
    assert_eq!(task_reviews(&rig).len(), 1);
    assert!(kept_replies(&rig).is_empty());
}

#[test]
fn verdict_on_last_line_of_200kb_answer_counts_and_saves_evidence() {
    let rig = build_rig("longreply 200kb verdict", &standard_fixture());
    let padding = "中".repeat(70_000); // ~210 KB UTF-8
    let verdict_line = format!("VERDICT PASS {TASK}: all checks green at end of long answer");
    let reply = format!("START-OF-LONG-REVIEW\n{padding}\n{verdict_line}");
    assert!(reply.len() > 200_000);
    prepare_turn(&rig, REVIEWER, "run1", &reply);
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(
        outcome.is_ok(),
        "200 KB verdict turn must settle: {outcome:?}"
    );
    let settlements = rig.recovery.settled.lock().unwrap();
    assert_eq!(settlements.len(), 1);
    let settled = &settlements[0].reply;
    assert!(
        settled.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES,
        "settled reply exceeds limit: {}",
        settled.len()
    );
    assert!(settled.starts_with("START-OF-LONG-REVIEW"), "{settled:.80}");
    assert!(settled.ends_with(&verdict_line));
    assert!(settled.contains("bytes omitted"));
    assert!(settled.contains("print full answer: wefton task reply "));
    assert!(
        wefton::channel_permission::permit("integrator", "task reply", REVIEWER, &[]).is_none()
    );
    assert!(
        settled.contains("ask the project leader or person to run that command"),
        "{settled:.300}"
    );
    assert!(
        settled.contains("請專案負責人或使用者執行"),
        "{settled:.300}"
    );
    // Find the saved file in the project's reply evidence directory.
    let saved_files: Vec<_> = std::fs::read_dir(
        rig_root(&rig)
            .join("evidence")
            .join(PROJECT)
            .join("reply-evidence"),
    )
    .expect("evidence/<project> must exist")
    .filter_map(|e| e.ok().map(|e| e.path()))
    .filter(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("reply-"))
    })
    .collect();
    assert_eq!(
        saved_files.len(),
        1,
        "expected 1 saved reply file, got {saved_files:?}"
    );
    let saved = std::fs::read_to_string(&saved_files[0]).unwrap();
    assert_eq!(saved, reply);
    assert_eq!(task_state(&rig), "REPORTED");
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1);
    assert_eq!(review_verdict(&reviews[0]), "PASS");
}

#[cfg(unix)]
#[test]
fn long_reply_settles_after_evidence_directory_is_writable_again() {
    use std::os::unix::fs::PermissionsExt;
    let rig = build_rig("longreply unwritable evidence", &standard_fixture());
    let ev_dir = rig_root(&rig)
        .join("evidence")
        .join(PROJECT)
        .join("reply-evidence");
    std::fs::create_dir_all(&ev_dir).unwrap();
    std::fs::set_permissions(&ev_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let reply = format!(
        "HEAD-UNWRITABLE-{}\nVERDICT PASS {TASK}: ok",
        "y".repeat(200_000)
    );
    prepare_turn(&rig, REVIEWER, "run1", &reply);
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    // Restore permissions before any assertion/drop.
    std::fs::set_permissions(&ev_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = outcome.unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("evidence_unavailable"))
    );
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    let pending = project_store(&rig)
        .list_page("turn-intents", "", 2)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].fields.get("reply"), Some(&text(&reply)));
    let (notices, _) = wefton_state_ports::leader_inbox::peek(project_store(&rig), PROJECT);
    assert!(
        notices
            .iter()
            .any(|notice| notice.kind == "reply_evidence_failure")
    );
    assert!(
        project_store(&rig)
            .list_page("messages", "", 64)
            .unwrap()
            .iter()
            .all(|row| message_body(row).get("reason") != Some(&text("reply_delivery_failed"))),
        "a saved review must not raise a delivery blocker"
    );
    let notices = messages_with_kind(&rig, "reply_evidence_failure");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].fields.get("to"), Some(&text(REVIEWER)));
    rig.clock
        .millis
        .fetch_add(30_001, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..2 {
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    let settlements = rig.recovery.settled.lock().unwrap();
    assert_eq!(settlements.len(), 1);
    let settled = &settlements[0].reply;
    assert!(settled.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES);
    assert!(settled.starts_with("HEAD-UNWRITABLE-"));
    assert!(settled.ends_with(&format!("VERDICT PASS {TASK}: ok")));
    assert!(settled.contains("bytes omitted"));
    assert!(settled.contains("wefton task reply"));
    let turn = &pending[0].id;
    let evidence = wefton_feature_ports::messages::reply_evidence::path(PROJECT, turn).unwrap();
    assert_eq!(
        std::fs::read_to_string(rig_root(&rig).join(evidence)).unwrap(),
        reply
    );
    assert!(
        project_store(&rig)
            .list_page("turn-intents", "", 2)
            .unwrap()
            .is_empty()
    );
    assert_eq!(task_state(&rig), "REPORTED");
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1);
    assert_eq!(review_verdict(&reviews[0]), "PASS");
}

#[test]
fn verdict_in_middle_of_200kb_answer_counts() {
    let rig = build_rig("longreply middle verdict", &standard_fixture());
    let head_pad = "a".repeat(100_000);
    let tail_pad = "b".repeat(100_000);
    let verdict_line = format!("VERDICT PASS {TASK}: hidden in the omitted middle");
    let example = format!("VERDICT FAIL {TASK}: this is a fenced example");
    let reply =
        format!("START\n{head_pad}\n{verdict_line}\n```text\n{tail_pad}\n{example}\n```\nEND");
    prepare_turn(&rig, REVIEWER, "run1", &reply);
    let outcome = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert!(
        outcome.is_ok(),
        "200 KB mid-verdict turn must settle: {outcome:?}"
    );
    let settlements = rig.recovery.settled.lock().unwrap();
    assert_eq!(settlements.len(), 1);
    let settled = &settlements[0].reply;
    assert!(
        !settled.contains(&verdict_line),
        "verdict line should have been omitted from the cut settlement"
    );
    assert!(settled.contains(&example));
    assert_eq!(task_state(&rig), "REPORTED");
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1);
    assert_eq!(review_verdict(&reviews[0]), "PASS");
}

#[test]
fn verdict_after_reply_evidence_limit_counts_and_keeps_utf8_prefix() {
    use wefton_feature_ports::messages::reply_evidence as evidence;
    let rig = build_rig("longreply over evidence cap", &standard_fixture());
    let prefix = "x".repeat(evidence::MAX_BYTES - 1);
    let reply = format!("{prefix}中\nVERDICT PASS {TASK}: considered after the evidence limit");
    prepare_turn(&rig, REVIEWER, "run1", &reply);
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let settlements = rig.recovery.settled.lock().unwrap();
    let settled = &settlements[0];
    assert!(settled.reply.contains("first 16 MiB kept"));
    assert!(
        settled
            .reply
            .contains("ask the author to resend missing text in smaller replies")
    );
    assert!(settled.reply.contains("請作者分段重傳遺漏文字"));
    let path = evidence::path(PROJECT, &settled.turn_id).unwrap();
    assert_eq!(
        std::fs::read_to_string(rig_root(&rig).join(path)).unwrap(),
        prefix
    );
    assert_eq!(review_verdict(&task_reviews(&rig)[0]), "PASS");
}

#[test]
fn existing_reply_evidence_requires_identical_content() {
    use wefton_feature_ports::messages::reply_evidence as evidence;
    use wefton_messages::reply_evidence::{Source, save};
    let rig = build_rig("longreply duplicate evidence", &standard_fixture());
    let source = || Source {
        project: PROJECT,
        turn: "collision",
        agent: REVIEWER,
        message: "test-message",
        task: Some(TASK),
        at: std::time::SystemTime::now(),
    };
    let path = rig
        .root()
        .join(evidence::path(PROJECT, "collision").unwrap());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "original").unwrap();
    assert_eq!(
        save(rig.state.as_ref(), source(), "different").err(),
        Some("evidence_conflict")
    );
    assert!(
        project_store(&rig)
            .get(evidence::COLLECTION, "collision")
            .unwrap()
            .is_none()
    );
    assert!(save(rig.state.as_ref(), source(), "original").is_ok());
    assert!(save(rig.state.as_ref(), source(), "original").is_ok());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    assert_eq!(
        save(rig.state.as_ref(), source(), "original with a suffix").err(),
        Some("evidence_conflict")
    );
}

#[test]
fn reply_retention_preserves_open_work_and_prints_the_removal_date() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use wefton_feature_ports::messages::reply_evidence as evidence;
    use wefton_foundation::core_error::JsonNumber;
    use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};
    use wefton_messages::reply_evidence::{Source, save};

    let rig = build_rig("longreply retention and read", &standard_fixture());
    let save_turn = |id, task| {
        let command = save(
            rig.state.as_ref(),
            Source {
                project: PROJECT,
                turn: id,
                agent: REVIEWER,
                message: REQ,
                task,
                at: SystemTime::now(),
            },
            "the kept answer",
        )
        .unwrap()
        .command();
        (
            rig.root().join(evidence::path(PROJECT, id).unwrap()),
            command,
        )
    };
    let (open, _) = save_turn("open-task", Some(TASK));
    let (attached, _) = save_turn("attached-later", None);
    project_store(&rig)
        .update("tasks", TASK, None, &mut |row| {
            let answer = JsonValue::Object([("turnId".into(), text("attached-later"))].into());
            row.fields
                .insert("workerTurnReplies".into(), JsonValue::Array(vec![answer]));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let (retired, command) = save_turn("unattached", None);
    let (review, _) = save_turn("running-review", None);
    let orphan = rig
        .root()
        .join(evidence::path(PROJECT, "unbound-review").unwrap());
    std::fs::write(&orphan, "published before its binding").unwrap();
    for turn in ["running-review", "unbound-review"] {
        put(
            project_store(&rig),
            "turn-intents",
            turn,
            [("messageId".into(), text(REQ))].into(),
        );
    }
    let now = SystemTime::now() + Duration::from_secs(3 * 86_400);
    let retention = JsonValue::Object(
        [
            "run_log_days",
            "temp_days",
            "reports_days",
            "reports_max_mb",
            "review_copies_retained_days",
            "review_copies_retained_max_mb",
        ]
        .into_iter()
        .map(|key| (key.into(), JsonValue::Number(JsonNumber::Unsigned(1))))
        .collect(),
    );
    let request = DataRetentionRequest {
        data_dir: rig_root(&rig),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: PROJECT.into(),
            name: "project".into(),
            repo: None,
            policy: JsonValue::Object(
                [(
                    "limits".into(),
                    JsonValue::Object([("retention".into(), retention)].into()),
                )]
                .into(),
            ),
            created_at: UNIX_EPOCH,
        },
        actor: "human:test".into(),
        dry_run: false,
        now,
    };
    let run = || prune_data_dir(rig.state.as_ref(), rig.agents.as_ref(), &request).unwrap();
    assert_eq!(run().counts["reply_evidence.pruned"].records, 1);
    assert_eq!(run().counts["reply_evidence.pruned"].records, 0);
    assert!(open.exists() && attached.exists() && review.exists() && orphan.exists());
    assert!(!retired.exists());

    let mut args = command.split_whitespace();
    assert_eq!(args.next(), Some("wefton"));
    let out = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .arg("--data-dir")
        .arg(rig.root())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let day = now.duration_since(UNIX_EPOCH).unwrap().as_secs() / 86_400;
    let date = wefton_foundation::local_time::day_text(day);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("[no longer kept since {date}]\n")
    );
}

#[test]
fn long_reply_recovery_from_intent_settles_once_and_keeps_evidence() {
    use wefton_feature_ports::messages::reply_evidence as evidence;
    use wefton_messages::tasks_messages::recovery_ops::{
        InterruptedMessage, recover_interrupted_message,
    };
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;

    let rig = build_rig("longreply before reply stage", &standard_fixture());
    let store = project_store(&rig);
    store
        .update("messages", REQ, None, &mut |row| {
            row.fields.extend([
                ("schema_version".into(), text("1")),
                ("from".into(), text("human:test")),
                ("to".into(), text(WORKER)),
                ("idempotency_key".into(), text("longreply-recovery")),
                ("priority".into(), text("normal")),
                ("delivery_state".into(), text("ROUTED")),
                ("seq".into(), noun(1)),
                ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
                ("response_required".into(), JsonValue::Bool(false)),
            ]);
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), text("IN_PROGRESS"));
            row.fields.insert("blocked".into(), JsonValue::Bool(false));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let reply = format!(
        "BLOCKER: waiting\n{}\nTASK_REPORT {TASK}: PARTIAL\n{}",
        "a".repeat(90_000),
        "b".repeat(90_000),
    );
    put(
        store,
        "turn-intents",
        "recovered-turn",
        [
            ("projectId".into(), text(PROJECT)),
            ("agentId".into(), text(WORKER)),
            ("turnId".into(), text("recovered-turn")),
            ("sessionId".into(), text("recovered-session")),
            ("role".into(), text("worker")),
            ("messageId".into(), text(REQ)),
            ("reply".into(), text(&reply)),
            // A complete reply's row carries the mark; without it the row
            // reads as early and recovery leaves it alone.
            ("early".into(), JsonValue::Bool(false)),
        ]
        .into(),
    );
    let owner = production_settlement(rig.state.clone(), rig.clock.clone());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = rig
            .root()
            .join(evidence::path(PROJECT, "recovered-turn").unwrap());
        let directory = path.parent().unwrap();
        std::fs::create_dir_all(directory).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = recover_interrupted_message(&owner, REQ, "run1", "human:test");
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            refused.unwrap_err().details.get("reason"),
            Some(&text("evidence_unavailable"))
        );
        assert!(store.list("settled-replies", &|_| true).unwrap().is_empty());
        let intent = store
            .get("turn-intents", "recovered-turn")
            .unwrap()
            .unwrap();
        assert_eq!(intent.fields.get("reply"), Some(&text(&reply)));
    }
    let recover = || recover_interrupted_message(&owner, REQ, "run1", "human:test").unwrap();
    assert_eq!(recover(), InterruptedMessage::Settled);
    assert_eq!(recover(), InterruptedMessage::Untouched);
    assert_eq!(
        task_row(&rig).fields.get("blocked"),
        Some(&JsonValue::Bool(false))
    );
    let replies = store.list("settled-replies", &|_| true).unwrap();
    assert_eq!(replies.len(), 1);
    assert!(matches!(replies[0].fields.get("reply"),
        Some(JsonValue::String(display)) if display.contains("wefton task reply recovered-turn")));
    let saved = rig
        .root()
        .join(evidence::path(PROJECT, "recovered-turn").unwrap());
    assert_eq!(std::fs::read_to_string(saved).unwrap(), reply);
}

/// Recovery reads a turn-intent row without the mark as early: even a
/// complete-looking reply is left for the session host's follow-up, never
/// settled here.
#[test]
fn rootfail_recovery_skips_an_unmarked_intent_row() {
    use wefton_messages::tasks_messages::recovery_ops::recover_interrupted_message;
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;

    let rig = build_rig("r7 unmarked intent", &standard_fixture());
    let store = project_store(&rig);
    store
        .update("messages", REQ, None, &mut |row| {
            row.fields.extend([
                ("schema_version".into(), text("1")),
                ("from".into(), text("human:test")),
                ("to".into(), text(WORKER)),
                ("idempotency_key".into(), text("r7-unmarked")),
                ("priority".into(), text("normal")),
                ("delivery_state".into(), text("ROUTED")),
                ("seq".into(), noun(1)),
                ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
                ("response_required".into(), JsonValue::Bool(false)),
            ]);
            Ok(Some(row.clone()))
        })
        .unwrap();
    put(
        store,
        "turn-intents",
        "unmarked-turn",
        [
            ("projectId".into(), text(PROJECT)),
            ("agentId".into(), text(WORKER)),
            ("turnId".into(), text("unmarked-turn")),
            ("sessionId".into(), text("unmarked-session")),
            ("role".into(), text("worker")),
            ("messageId".into(), text(REQ)),
            (
                "reply".into(),
                text(&format!("TASK_REPORT {TASK}: COMPLETE tip=abcdefabcdef")),
            ),
        ]
        .into(),
    );
    let owner = production_settlement(rig.state.clone(), rig.clock.clone());
    let pending = recover_interrupted_message(&owner, REQ, "run1", "human:test");
    assert_eq!(
        pending.unwrap_err().details.get("reason"),
        Some(&text("turn_follow_up_pending")),
        "the host's follow-up stays owed"
    );
    assert!(
        store.list("settled-replies", &|_| true).unwrap().is_empty(),
        "nothing settles from an unmarked row"
    );
    assert!(
        store
            .get("turn-intents", "unmarked-turn")
            .unwrap()
            .is_some(),
        "the row stays for the sweeper"
    );
}

#[test]
fn verdict_miss_keeps_one_long_reply_and_the_correction_is_read_whole() {
    let rig = build_rig("longreply verdict miss", &standard_fixture());
    let reply = format!(
        "No final verdict yet.\n{}\n```text\nVERDICT FAIL {TASK}: example\n```",
        "a".repeat(90_000)
    );
    prepare_turn(&rig, REVIEWER, "run1", &reply);
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let attempt = project_store(&rig)
        .get("verdict-attempts", REQ)
        .unwrap()
        .unwrap();
    assert!(task_reviews(&rig).is_empty());
    assert!(!attempt.fields.contains_key("reply"));
    let Some(JsonValue::String(turn)) = attempt.fields.get("turnId") else {
        panic!("the verdict miss must name its saved turn");
    };
    let path = wefton_feature_ports::messages::reply_evidence::path(PROJECT, turn).unwrap();
    assert_eq!(
        std::fs::read_to_string(rig.root().join(path)).unwrap(),
        reply
    );
    prepare_turn(
        &rig,
        REVIEWER,
        "run2",
        &format!("VERDICT PASS {TASK}: final review"),
    );
    rig.session
        .run_host(&step_request(REVIEWER, "run2"))
        .unwrap();
    assert_eq!(review_verdict(&task_reviews(&rig)[0]), "PASS");
}
