//! ACCEPTANCE:
use std::collections::BTreeMap;
use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
    AutoReviewOutcome, after_report,
};
use wefton_feature_ports::compose::{self};
use wefton_feature_ports::messages::{DispatchAction, MessageService};
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::StatePorts;

use crate::u_role_auto_review::fixture::{
    Fx, LEAD, PROJECT, WORKER, WORKER_ID, audit_events, raw_set, stored_field,
};
use crate::u_role_auto_review::setup_review;

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn set_review_mode(f: &Fx, mode: &str) {
    f.state
        .store()
        .update("projects", PROJECT, None, &mut |record| {
            let review =
                BTreeMap::from([("mode".to_string(), JsonValue::String(mode.to_string()))]);
            let policy = BTreeMap::from([("review".to_string(), JsonValue::Object(review))]);
            record
                .fields
                .insert("policy".to_string(), JsonValue::Object(policy));
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn dispatch_report(
    f: &Fx,
    h: &compose::ServiceHandles,
    id: &str,
    tier: &str,
    review: &str,
    round: u64,
) {
    h.dispatch_action(
        id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: tier.into(),
            review: review.into(),
            reviewer: "any".into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    if round > 0 {
        raw_set(
            f,
            id,
            "reworkRound",
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(round)),
        );
    }
    h.report_task(id, WORKER, &[], &[], Some("done")).unwrap();
}

fn leader_texts(f: &Fx) -> Vec<String> {
    f.state
        .store()
        .list("messages", &|_| true)
        .unwrap()
        .iter()
        .map(|m| format!("{:?}", m.fields))
        .collect()
}

fn events_named(f: &Fx, action: &str) -> Vec<JsonValue> {
    audit_events(f)
        .into_iter()
        .filter(|e| field(e, "action") == Some(&JsonValue::String(action.into())))
        .collect()
}

fn assert_unreviewed(f: &Fx, id: &str, mode: &str, tier: &str) {
    let events = events_named(f, "auto_review.unreviewed");
    assert_eq!(
        events.len(),
        1,
        "expected exactly one auto_review.unreviewed event, got {events:?}"
    );
    let event = &events[0];
    assert_eq!(
        field(event, "scope"),
        Some(&JsonValue::Object(BTreeMap::from([
            ("projectId".into(), JsonValue::String(PROJECT.into())),
            ("taskId".into(), JsonValue::String(id.into())),
        ])))
    );
    let data = field(event, "data").expect("audit data");
    assert_eq!(
        field(data, "mode"),
        Some(&JsonValue::String(mode.into())),
        "unreviewed event mode: {event:?}"
    );
    assert_eq!(
        field(data, "tier"),
        Some(&JsonValue::String(tier.into())),
        "unreviewed event tier: {event:?}"
    );
    assert_eq!(
        field(data, "reportRevision"),
        Some(&stored_field(f, id, "reportRevision")),
        "unreviewed event reportRevision: {event:?}"
    );
}

fn assert_suppressed_delivery(f: &Fx, id: &str, mode: &str, tier: &str) {
    let texts = leader_texts(f);
    assert_eq!(texts.len(), 1, "leader deliveries: {texts:?}");
    assert!(
        texts[0].contains("unreviewed") && texts[0].contains(mode),
        "delivery must contain unreviewed and {mode}: {}",
        texts[0]
    );
    let task = f.state.store().get("tasks", id).unwrap().unwrap();
    assert!(wefton_feature_ports::messages::report_delivery(&task.fields, 1).is_some());
    assert_unreviewed(f, id, mode, tier);
}

// Explicit standard behaves exactly as base.
#[test]
fn r2_explicit_standard_t2_full_reviewed() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert!(leader_texts(&f).is_empty());
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

#[test]
fn r2_explicit_standard_t1_rework_sampled_in_reviewed() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    dispatch_report(&f, &h, &id, "T1", "sampled", 1);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert!(leader_texts(&f).is_empty());
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

#[test]
fn r2_explicit_standard_t1_sampled_out_legacy_line() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    dispatch_report(&f, &h, &id, "T1", "sampled", 0);
    assert!(review.calls.lock().unwrap().is_empty());
    let texts = leader_texts(&f);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("Review: not sampled"), "{}", texts[0]);
    assert!(!texts[0].contains("unreviewed"), "{}", texts[0]);
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

#[test]
fn r2_explicit_standard_t0_legacy_line() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    dispatch_report(&f, &h, &id, "T0", "none", 1);
    assert!(review.calls.lock().unwrap().is_empty());
    let texts = leader_texts(&f);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains("Review: review skipped: T0"),
        "{}",
        texts[0]
    );
    assert!(!texts[0].contains("unreviewed"), "{}", texts[0]);
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

#[test]
fn report_migrates_legacy_review_mode_before_auto_review() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    f.state
        .store()
        .update("projects", PROJECT, None, &mut |record| {
            let review = JsonValue::Object(BTreeMap::from([(
                "mode".into(),
                JsonValue::String("off".into()),
            )]));
            let limits = JsonValue::Object(BTreeMap::from([("review".into(), review)]));
            record.fields.insert(
                "policy".into(),
                JsonValue::Object(BTreeMap::from([("limits".into(), limits)])),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert!(review.calls.lock().unwrap().is_empty());
    let row = f.state.store().get("projects", PROJECT).unwrap().unwrap();
    let JsonValue::Object(policy) = &row.fields["policy"] else {
        panic!("policy")
    };
    assert!(policy.contains_key("review"));
}

#[test]
fn r2_absent_mode_t2_full_reviewed() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert!(leader_texts(&f).is_empty());
}

// Already assigned review survives a flip to off.
#[test]
fn r3_already_assigned_survives_mode_off() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    set_review_mode(&f, "off");
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert!(leader_texts(&f).is_empty());
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

// PASS delivery path unchanged under off.
#[test]
fn r4_pass_delivery_unchanged_under_off() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    // On Windows a PASS is delivered only for a report sealed as a native candidate
    // so the worker row with the fixture collector exists before the
    // report and the report names its tip, as in t2_pass_after_rework_delivers_once.
    #[cfg(windows)]
    {
        h.dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::Assign {
                seat: WORKER_ID.into(),
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .unwrap();
        f.state
            .store()
            .insert(
                "agents",
                &wefton_state_ports::store::InsertRecord {
                    id: WORKER_ID.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), JsonValue::String(PROJECT.into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        ("worktree".into(), JsonValue::String(r"C:\fixture".into())),
                        (
                            "testCollectorReply".into(),
                            JsonValue::String("b461-fixture".into()),
                        ),
                    ]),
                },
            )
            .unwrap();
        h.report_task(
            &id,
            WORKER,
            &[],
            &[],
            Some(&format!(
                "done tip={}",
                crate::u_role_auto_review::DELIVERY_OID
            )),
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    set_review_mode(&f, "off");
    #[cfg(not(windows))]
    f.state
        .store()
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: WORKER_ID.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("worktree".into(), JsonValue::String("/fixture".into())),
                ]),
            },
        )
        .unwrap();
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    let texts = leader_texts(&f);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("PASS by r2"), "{}", texts[0]);
    assert!(!texts[0].contains("unreviewed"), "{}", texts[0]);
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

// N1: off suppresses every review.
#[test]
fn n1_off_suppresses_t2_full() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "off");
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called under off"
    );
    assert_suppressed_delivery(&f, &id, "off", "T2");
    set_review_mode(&f, "standard");
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Delivered
    );
    assert!(review.calls.lock().unwrap().is_empty());
}

#[test]
fn n1_off_suppresses_t1_rework_sampled_in() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "off");
    dispatch_report(&f, &h, &id, "T1", "sampled", 1);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called under off"
    );
    assert_suppressed_delivery(&f, &id, "off", "T1");
}

#[test]
fn n1_off_suppresses_t3_full() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "off");
    dispatch_report(&f, &h, &id, "T3", "full", 0);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called under off"
    );
    assert_suppressed_delivery(&f, &id, "off", "T3");
}

// N2: t3-only suppresses non-T3.
#[test]
fn n2_t3_only_suppresses_t2_full() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called for T2 under t3-only"
    );
    assert_suppressed_delivery(&f, &id, "t3-only", "T2");
}

#[test]
fn n2_t3_only_suppresses_t1_rework() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T1", "sampled", 1);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called for T1 under t3-only"
    );
    assert_suppressed_delivery(&f, &id, "t3-only", "T1");
}

#[test]
fn n2_t3_only_t0_delivery_marked() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T0", "none", 1);
    assert!(review.calls.lock().unwrap().is_empty());
    assert_suppressed_delivery(&f, &id, "t3-only", "T0");
}

#[test]
fn n2_t3_only_t1_sampled_out_marked() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T1", "sampled", 0);
    assert!(review.calls.lock().unwrap().is_empty());
    assert_suppressed_delivery(&f, &id, "t3-only", "T1");
}

// N3: t3-only still reviews T3.
#[test]
fn n3_t3_only_still_reviews_t3() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T3", "full", 0);
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r2".into())]
    );
    assert!(leader_texts(&f).is_empty());
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
}

// N4: unknown mode refused at the decision point, never read as off.
#[test]
fn n4_unknown_mode_refused() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "bogus");
    // (ii) through production entry report_task first.
    dispatch_report(&f, &h, &id, "T2", "full", 0);
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "reviewer must not be called for unknown mode"
    );
    assert!(
        leader_texts(&f).is_empty(),
        "no leader delivery for unknown mode: {:?}",
        leader_texts(&f)
    );
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("REPORTED".into())
    );
    let failed = events_named(&f, "auto_review.failed");
    assert_eq!(failed.len(), 1, "auto_review.failed events: {failed:?}");
    assert_eq!(
        field(field(&failed[0], "data").expect("data"), "reason"),
        Some(&JsonValue::String("review_mode_invalid".into())),
        "auto_review.failed must carry review_mode_invalid: {:?}",
        failed[0]
    );
    // (i) direct after_report returns the refusal.
    let error = after_report(&h, PROJECT, &id, WORKER).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput, "error: {error:?}");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_mode_invalid".into())),
        "error details: {error:?}"
    );
    assert!(
        error.message.contains("invalid review.mode"),
        "EN text missing: {}",
        error.message
    );
    assert!(
        error.message.contains("無效"),
        "zh-TW text missing: {}",
        error.message
    );
}

// N5: T3 dispatchable through production entries.
#[test]
fn n5_t3_dispatchable_through_production_entries() {
    let parsed = wefton_contracts::dispatch_directives::dispatch_directives_of(
        "DISPATCH t3-task: seat worker-1; tier T3; review full; reviewer any",
    );
    assert_eq!(
        parsed,
        vec![
            wefton_contracts::dispatch_directives::DispatchDirective::Dispatch {
                task_id: "t3-task".into(),
                seat: "worker-1".into(),
                tier: "T3".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
                context: None,
            }
        ]
    );
    let (f, id, _g, h, _review) = setup_review(LEAD);
    h.dispatch_action(
        &id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: "T3".into(),
            review: "full".into(),
            reviewer: "any".into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T3".into())
    );
}

// The host never raises the tier: a task with security words whose
// DISPATCH line says T2 stays T2, with the review the line names.
#[test]
fn dispatcher_tier_stands_for_security_words_with_full_review() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    raw_set(
        &f,
        &id,
        "description",
        JsonValue::String("Rotate the sandbox signing secret and fix the permission check".into()),
    );
    dispatch_line(&h, &id, "T2", "full");
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T2".into())
    );
    assert_no_raise(&f);
    h.report_task(&id, WORKER, &[], &[], Some("done")).unwrap();
    assert_eq!(
        review.calls.lock().unwrap().len(),
        1,
        "the T2 line names full review under standard"
    );
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

// The same T2 line under t3-only: the tier stands, and the task goes
// out unreviewed, which is what T2 means under t3-only.
#[test]
fn dispatcher_tier_stands_for_security_words_unreviewed_under_t3_only() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    raw_set(
        &f,
        &id,
        "description",
        JsonValue::String("Rotate the sandbox signing secret and fix the permission check".into()),
    );
    dispatch_line(&h, &id, "T2", "full");
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T2".into())
    );
    assert_no_raise(&f);
    h.report_task(&id, WORKER, &[], &[], Some("done")).unwrap();
    assert!(review.calls.lock().unwrap().is_empty());
    assert_suppressed_delivery(&f, &id, "t3-only", "T2");
}

// Harmless words stay harmless: "delete the unused import" keeps the
// dispatcher's T1, and the first report is not sampled.
#[test]
fn dispatcher_tier_stands_for_harmless_delete_words_without_review() {
    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    raw_set(
        &f,
        &id,
        "description",
        JsonValue::String("delete the unused import".into()),
    );
    dispatch_line(&h, &id, "T1", "sampled");
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T1".into())
    );
    assert_no_raise(&f);
    h.report_task(&id, WORKER, &[], &[], Some("done")).unwrap();
    assert!(review.calls.lock().unwrap().is_empty());
    let texts = leader_texts(&f);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("Review: not sampled"), "{}", texts[0]);
    assert!(events_named(&f, "auto_review.unreviewed").is_empty());
}

fn dispatch_line(h: &compose::ServiceHandles, id: &str, tier: &str, review: &str) {
    let line = format!("DISPATCH {id}: seat worker-1; tier {tier}; review {review}; reviewer any");
    let (line_tier, plan_review, reviewer) =
        match wefton_contracts::dispatch_directives::dispatch_decision_of(&line) {
            Ok(wefton_contracts::dispatch_directives::DispatchDirective::Dispatch {
                tier,
                review,
                reviewer,
                ..
            }) => (tier, review, reviewer),
            other => panic!("the line must parse as a dispatch: {other:?}"),
        };
    assert_eq!(line_tier, tier);
    h.dispatch_action(
        id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: line_tier,
            review: plan_review,
            reviewer,
            skills: Vec::new(),
        },
    )
    .unwrap();
}

fn assert_no_raise(f: &Fx) {
    let raised: Vec<String> = audit_events(f)
        .into_iter()
        .filter(|e| field(e, "action") == Some(&JsonValue::String("task.dispatched".into())))
        .filter_map(|e| {
            let data = field(&e, "data")?;
            let from = field(data, "tierRaisedFrom")?;
            Some(format!("{from:?}"))
        })
        .collect();
    assert!(raised.is_empty(), "no raise may be recorded: {raised:?}");
}

// N6: suppressed T1 does not consume a sample.
#[test]
fn n6_suppressed_t1_does_not_consume_sample() {
    for mode in ["off", "t3-only"] {
        let (f, id, _g, h, review) = setup_review(LEAD);
        set_review_mode(&f, mode);
        dispatch_report(&f, &h, &id, "T1", "sampled", 1);
        assert!(
            review.calls.lock().unwrap().is_empty(),
            "reviewer must not be called under {mode}"
        );
        let sampling = f.state.store().list("review-sampling", &|_| true).unwrap();
        assert!(
            sampling.is_empty(),
            "suppressed T1 under {mode} must not write a sampling decision: {sampling:?}"
        );
    }
}

#[test]
fn mode_change_releases_a_review_seat_wait() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
        deliver_report_results, release_waiting_report,
    };

    for (mode, sweep) in [("off", false), ("t3-only", true)] {
        let (f, id, _g, h, _) = setup_review(LEAD);
        dispatch_report(&f, &h, &id, "T2", "full", 0);
        // The slot fixture assigns immediately. Set up the corresponding
        // unassigned report that the real runner covers in the CLI test.
        raw_set(&f, &id, "reviewerAgentId", JsonValue::Null);
        raw_set(&f, &id, "reviewRequestMessageId", JsonValue::Null);
        raw_set(
            &f,
            &id,
            wefton_contracts::review_wait::SEAT_WAIT,
            JsonValue::Object(BTreeMap::from([(
                "revision".into(),
                stored_field(&f, &id, "reportRevision"),
            )])),
        );
        set_review_mode(&f, mode);
        if sweep {
            deliver_report_results(&h, PROJECT).unwrap();
        } else {
            assert!(release_waiting_report(&h, PROJECT, &id).unwrap());
        }
        assert!(!release_waiting_report(&h, PROJECT, &id).unwrap());
        deliver_report_results(&h, PROJECT).unwrap();
        assert_suppressed_delivery(&f, &id, mode, "T2");
        let task = f.state.store().get("tasks", &id).unwrap().unwrap();
        assert!(
            !task
                .fields
                .contains_key(wefton_contracts::review_wait::SEAT_WAIT)
        );
    }
}

#[test]
fn t0_under_t3_only_delivery_opens_promotion() {
    let (f, id, _g, h, _) = setup_review(LEAD);
    set_review_mode(&f, "t3-only");
    dispatch_report(&f, &h, &id, "T0", "none", 0);
    let task = f.state.store().get("tasks", &id).unwrap().unwrap();
    assert_eq!(
        wefton_feature_ports::messages::delivered_review_skip(&task.fields),
        Some("t3-only")
    );
}

// A report that no dispatch gave a review plan is not a matter of the review mode.
#[test]
fn a_report_without_a_review_plan_is_outside_the_review_mode() {
    for mode in ["off", "t3-only"] {
        let (f, id, _g, h, _) = setup_review(LEAD);
        set_review_mode(&f, mode);
        raw_set(&f, &id, "assignee", JsonValue::String(WORKER_ID.into()));
        h.report_task(&id, WORKER, &[], &[], Some("done")).unwrap();
        let out = after_report(&h, PROJECT, &id, WORKER).unwrap();
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results(
            &h, PROJECT,
        )
        .unwrap();
        assert_eq!(out, AutoReviewOutcome::NotApplicable, "{mode}");
        assert!(
            leader_texts(&f).is_empty(),
            "{mode}: {:?}",
            leader_texts(&f)
        );
    }
}

#[test]
fn t2_answer_no_change_without_git_proof_delivers_once_without_closing() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results;

    let report_answer_no_change = |f: &Fx, h: &compose::ServiceHandles, id: &str| {
        h.dispatch_action(
            id,
            "agent:d1",
            &DispatchAction::Assign {
                seat: WORKER_ID.into(),
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .unwrap();
        raw_set(f, id, "state", JsonValue::String("REPORTED".into()));
        raw_set(
            f,
            id,
            "reportRevision",
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
        );
        raw_set(f, id, "answerNoChange", JsonValue::Bool(true));
        raw_set(f, id, "summary", JsonValue::String("answer".into()));
        after_report(h, PROJECT, id, WORKER).unwrap()
    };

    for mode in ["off", "t3-only"] {
        let (f, id, _g, h, review) = setup_review(LEAD);
        set_review_mode(&f, mode);
        assert_eq!(
            report_answer_no_change(&f, &h, &id),
            AutoReviewOutcome::Delivered,
            "{mode}"
        );
        assert!(review.calls.lock().unwrap().is_empty(), "{mode}");
        // Replaying delivery via after_report or sweep delivers nothing extra.
        assert_eq!(
            after_report(&h, PROJECT, &id, WORKER).unwrap(),
            AutoReviewOutcome::Delivered,
            "{mode}"
        );
        deliver_report_results(&h, PROJECT).unwrap();
        let texts = leader_texts(&f);
        assert_eq!(texts.len(), 1, "{mode}: {texts:?}");
        assert!(
            texts[0].contains("unreviewed") && texts[0].contains(mode),
            "{texts:?}"
        );
        assert!(!texts[0].contains("No change: yes"), "{texts:?}");
        assert_eq!(
            stored_field(&f, &id, "state"),
            JsonValue::String("REPORTED".into())
        );
        assert_unreviewed(&f, &id, mode, "T2");
    }

    let (f, id, _g, h, review) = setup_review(LEAD);
    set_review_mode(&f, "standard");
    assert_eq!(
        report_answer_no_change(&f, &h, &id),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
    f.state
        .store()
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: WORKER_ID.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("worktree".into(), JsonValue::String("/fixture".into())),
                ]),
            },
        )
        .unwrap();
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    // Replaying verdict and sweep delivers nothing extra.
    assert_eq!(
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict(
            &h, &id, "agent:r2", "r2",
        )
        .unwrap(),
        AutoReviewOutcome::Delivered
    );
    deliver_report_results(&h, PROJECT).unwrap();
    let texts = leader_texts(&f);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains("PASS by r2") && !texts[0].contains("No change: yes"),
        "{texts:?}"
    );
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("REPORTED".into())
    );
}
