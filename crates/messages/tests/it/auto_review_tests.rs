use super::*;
#[test]
fn t0_delivers_without_review() {
    let (f, id, _graph, h) = setup(LEAD);
    report_t0(&f, &id, &h);
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    let body = format!("{:?}", messages[0].fields);
    assert!(
        body.contains("result.txt")
            && body.contains("finished")
            && body.contains("check-one")
            && body.contains("reworkRound")
            && body.contains("review skipped: T0")
            && body.contains(LEAD_ID)
    );
    assert!(!stored_has_field(&f, &id, "reviewRequestMessageId"));
    assert!(stored_has_field(&f, &id, "reportDeliveries"));
}
#[test]
fn t0_delivery_is_once_per_revision() {
    let (f, id, _graph, h) = setup("human:owner");
    report_t0(&f, &id, &h);
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Delivered
    );
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Delivered
    );
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    assert!(format!("{:?}", messages[0].fields).contains(LEAD_ID));
}
#[test]
fn no_plan_is_not_applicable() {
    let (f, id, _graph, h) = setup(LEAD);
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::NotApplicable
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn delivery_receipt_prevents_replay_after_message_window() {
    let (f, id, _graph, h) = setup(LEAD);
    report_t0(&f, &id, &h);
    advance_clock(&f, 8 * 24 * 60 * 60 * 1000);
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Delivered
    );
    assert_eq!(
        f.state.store().list("messages", &|_| true).unwrap().len(),
        1
    );
}

fn dispatch_t2(h: &compose::ServiceHandles, id: &str, reviewer: &str) {
    h.dispatch_action(
        id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: "T2".into(),
            review: "full".into(),
            reviewer: reviewer.into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    h.report_task(id, WORKER, &[], &[], Some("finished"))
        .unwrap();
}
#[test]
fn t2_assigns_cross_vendor_reviewer() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r2".into())]
    );
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn named_reviewer_used_when_eligible() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "r3");
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r3".into())]
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}
/// No seat of another vendor can start: the assignment itself decides
/// whether to queue on one, to review within the one vendor, or to wait.
#[test]
fn without_a_free_seat_of_another_vendor_the_assignment_decides() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    f.agents.remove_member(PROJECT, "r2");
    f.agents.remove_member(PROJECT, "r3");
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r1".into())]
    );
}
#[test]
fn no_reviewer_notifies_once() {
    let (f, id, _graph, h, review) = setup_review("human:owner");
    for seat in ["r1", "r2", "r3"] {
        f.agents.remove_member(PROJECT, seat);
    }
    dispatch_t2(&h, &id, "any");
    assert!(review.calls.lock().unwrap().is_empty());
    assert!(matches!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Waiting(_)
    ));
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    assert!(
        format!("{:?}", messages[0].fields)
            .contains("review waiting: no reviewer seat of another vendor")
    );
    assert!(format!("{:?}", messages[0].fields).contains(LEAD_ID));
    raw_set(
        &f,
        &id,
        wefton_contracts::review_wait::INSTRUCTION_CHECK_REASON,
        JsonValue::String("a later check gave a different explanation".into()),
    );
    assert!(matches!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Waiting(_)
    ));
    let replayed = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].fields, messages[0].fields);
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("REPORTED".into())
    );
}

#[test]
fn report_task_triggers_auto_review() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "any");
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert_eq!(
        stored_field(&f, &id, "reviewerAgentId"),
        JsonValue::String("r2".into())
    );
}
#[test]
fn t2_fail_reworks_without_leader_message() {
    let (f, id, _graph, h, _) = setup_review(LEAD);
    dispatch_t2(&h, &id, "any");
    h.record_review(&id, "agent:r2", "r2", "FAIL", Some("repair"), None)
        .unwrap();
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("IN_PROGRESS".into())
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(WORKER_ID.into())
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn t2_pass_after_rework_delivers_once() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "any");
    h.record_review(&id, "agent:r2", "r2", "FAIL", None, None)
        .unwrap();
    #[cfg(windows)]
    {
        f.state
            .store()
            .insert(
                "agents",
                &InsertRecord {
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
            Some(&format!("done repaired tip={DELIVERY_OID}")),
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    {
        h.report_task(&id, WORKER, &[], &[], Some("repaired"))
            .unwrap();
        f.state
            .store()
            .insert(
                "agents",
                &InsertRecord {
                    id: WORKER_ID.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), JsonValue::String(PROJECT.into())),
                        ("worktree".into(), JsonValue::String("/fixture".into())),
                    ]),
                },
            )
            .unwrap();
    }
    assert_eq!(review.calls.lock().unwrap().len(), 2);
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    let text = format!("{:?}", messages[0].fields);
    assert!(
        text.contains("PASS by r2") && text.contains("repaired") && text.contains("reworkRound")
    );
    assert_eq!(
        stored_field(&f, &id, "reworkRound"),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))
    );
}
#[test]
fn leader_cancel_stops_chain() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "any");
    h.cancel_task(&id, LEAD).unwrap();
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("CANCELLED".into())
    );
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::NotApplicable
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert_eq!(
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict(
            &h, &id, "agent:r2", "r2",
        )
        .unwrap(),
        AutoReviewOutcome::NotApplicable
    );
}
#[test]
fn routing_error_is_audited_without_losing_report() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .fail_selection
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        stored_field(&f, &id, "state"),
        JsonValue::String("REPORTED".into())
    );
    assert!(
        audit_events(&f)
            .iter()
            .any(|e| format!("{:?}", e).contains("auto_review.failed")
                && format!("{:?}", e).contains("selection failed"))
    );
}

fn report_t1(f: &Fx, h: &compose::ServiceHandles, id: &str, round: u64) {
    raw_set(
        f,
        id,
        "declaredPaths",
        JsonValue::Array(vec![JsonValue::String(format!("t1/{id}.rs"))]),
    );
    h.dispatch_action(
        id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: "T1".into(),
            review: "sampled".into(),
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
fn new_dispatch_task(f: &Fx) -> String {
    let mut request = req(LEAD);
    request.assignee_agent_id = Some("d1".into());
    must_create(f, &request).id
}
#[test]
fn t1_sampling_every_fifth() {
    let (f, first, mut graph, mut h, review) = setup_review(LEAD);
    let mut ids = vec![first];
    for index in 0..5 {
        if index > 0 {
            drop(h);
            drop(graph);
            (graph, h) = rebuild_with(&f, review.clone());
            ids.push(new_dispatch_task(&f));
        }
        report_t1(&f, &h, &ids[index], 0);
        assert_eq!(review.calls.lock().unwrap().len(), usize::from(index == 4));
    }
    assert_eq!(review.calls.lock().unwrap()[0].0, ids[4]);
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 4);
    assert!(
        messages
            .iter()
            .all(|m| format!("{:?}", m.fields).contains("not sampled"))
    );
    let sampling = f.state.store().list("review-sampling", &|_| true).unwrap();
    assert_eq!(sampling.len(), 1);
    assert_eq!(
        sampling[0].fields.get("count"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(0)
        ))
    );
}
#[test]
fn t1_rework_always_reviewed() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    report_t1(&f, &h, &id, 1);
    assert_eq!(review.calls.lock().unwrap().len(), 1);
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn t1_same_revision_counts_once() {
    let (f, first, _graph, h, review) = setup_review(LEAD);
    report_t1(&f, &h, &first, 0);
    for _ in 0..7 {
        assert_eq!(
            after_report(&h, PROJECT, &first, WORKER).unwrap(),
            AutoReviewOutcome::Delivered
        );
    }
    for index in 1..5 {
        let id = new_dispatch_task(&f);
        report_t1(&f, &h, &id, 0);
        assert_eq!(review.calls.lock().unwrap().len(), usize::from(index == 4));
    }
    assert_eq!(
        f.state.store().list("messages", &|_| true).unwrap().len(),
        4
    );
}

#[test]
fn full_review_skips_assignee_reviewer() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    h.dispatch_action(
        &id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: "r2".into(),
            tier: "T2".into(),
            review: "full".into(),
            reviewer: "any".into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    h.report_task(&id, "agent:r2", &[], &[], Some("done"))
        .unwrap();
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id, "agent:d1".into(), "r3".into())]
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn delivery_refuses_a_revision_without_a_report() {
    let (f, _id, _graph, h) = setup(LEAD);
    raw_task(&f, "task-unassigned", "REPORTED", None, &[]);
    assert!(
        !h.give_report_result(
            PROJECT,
            "task-unassigned",
            0,
            wefton_feature_ports::messages::ReportReview::Passed {
                id: "",
                line: "result"
            }
        )
        .unwrap()
    );
    assert!(!stored_has_field(&f, "task-unassigned", "reportDeliveries"));
}

#[test]
fn t2_auto_partitions_two_areas_to_distinct_reviewers() {
    // Automatic review partitions a two-area diff and
    // assigns distinct reviewers in one call instead of selecting one.
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .two_areas
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "partitioned path must not use single assign"
    );
    let partitioned = review.partitioned_calls.lock().unwrap();
    assert_eq!(partitioned.len(), 1, "one partitioned assignment");
    let (task, actor, assignments) = &partitioned[0];
    assert_eq!(task, &id);
    assert_eq!(actor, "agent:d1");
    assert_eq!(assignments.len(), 2, "two areas become two parts");
    let mut reviewers: Vec<String> = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut areas: Vec<String> = Vec::new();
    for assignment in assignments {
        let JsonValue::Object(fields) = assignment else {
            panic!("assignment must be an object: {assignment:?}");
        };
        reviewers.push(match fields.get("reviewer") {
            Some(JsonValue::String(reviewer)) => reviewer.clone(),
            other => panic!("assignment needs a reviewer: {other:?}"),
        });
        parts.push(match fields.get("part") {
            Some(JsonValue::String(part)) => part.clone(),
            other => panic!("assignment needs a part: {other:?}"),
        });
        areas.push(match fields.get("area") {
            Some(JsonValue::String(area)) => area.clone(),
            other => panic!("assignment needs an area: {other:?}"),
        });
    }
    reviewers.sort();
    assert_eq!(reviewers, vec!["r2".to_string(), "r3".to_string()]);
    parts.sort();
    assert_eq!(parts, vec!["p1".to_string(), "p2".to_string()]);
    areas.sort();
    assert_eq!(areas, vec!["docs".to_string(), "lib".to_string()]);
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty(),
        "no waiting notice when capacity covers every part"
    );
}

#[test]
fn t2_partial_partition_retry_keeps_assigned_part() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .two_areas
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    review.partitioned_calls.lock().unwrap().clear();
    f.state
        .store()
        .update("tasks", &id, None, &mut |record| {
            record
                .fields
                .insert("reviewerAgentId".into(), JsonValue::String("r3".into()));
            record.fields.insert(
                "reviewRequestMessageId".into(),
                JsonValue::String("request-p1".into()),
            );
            record.fields.insert(
                "reviewPartsRevision".into(),
                record.fields["reportRevision"].clone(),
            );
            record.fields.insert(
                "reviewPartsFiles".into(),
                JsonValue::Array(vec![
                    JsonValue::String("docs/a.txt".into()),
                    JsonValue::String("lib/b.txt".into()),
                ]),
            );
            record.fields.insert(
                "reviewParts".into(),
                JsonValue::Object(BTreeMap::from([
                    (
                        "p1".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("area".into(), JsonValue::String("docs".into())),
                            ("reviewer".into(), JsonValue::String("r3".into())),
                            ("request".into(), JsonValue::String("request-p1".into())),
                        ])),
                    ),
                    (
                        "p2".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("area".into(), JsonValue::String("lib".into())),
                            ("reviewer".into(), JsonValue::String(String::new())),
                            ("request".into(), JsonValue::String(String::new())),
                        ])),
                    ),
                ])),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    f.agents.set_busy("r3");
    after_report(&h, PROJECT, &id, WORKER).unwrap();
    let calls = review.partitioned_calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "partial manifest must be retried");
    let assignments = &calls[0].2;
    let JsonValue::Object(first) = &assignments[0] else {
        panic!("part object")
    };
    let JsonValue::Object(second) = &assignments[1] else {
        panic!("part object")
    };
    assert_eq!(first.get("reviewer"), Some(&JsonValue::String("r3".into())));
    assert_eq!(
        second.get("reviewer"),
        Some(&JsonValue::String("r2".into()))
    );
}

#[test]
fn t2_new_revision_ignores_old_parts_manifest() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .two_areas
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    review.partitioned_calls.lock().unwrap().clear();
    f.state
        .store()
        .update("tasks", &id, None, &mut |record| {
            record.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
            );
            record.fields.insert(
                "reviewPartsRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            );
            record.fields.insert(
                "reviewParts".into(),
                JsonValue::Object(BTreeMap::from([(
                    "old".into(),
                    JsonValue::Object(BTreeMap::new()),
                )])),
            );
            record
                .fields
                .insert("reviewerAgentId".into(), JsonValue::Null);
            record
                .fields
                .insert("reviewRequestMessageId".into(), JsonValue::Null);
            Ok(Some(record.clone()))
        })
        .unwrap();
    after_report(&h, PROJECT, &id, WORKER).unwrap();
    assert_eq!(review.partitioned_calls.lock().unwrap().len(), 1);
}

#[test]
fn t2_incomplete_scope_holds_with_bilingual_reason() {
    // Incomplete verified evidence holds with
    // review_scope_incomplete (bilingual), assigning nothing.
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .incomplete_scope
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "no single assign when scope is incomplete"
    );
    assert!(
        review.partitioned_calls.lock().unwrap().is_empty(),
        "no partitioned assign when scope is incomplete"
    );
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1, "one waiting notice");
    let body = format!("{:?}", messages[0].fields);
    assert!(
        body.contains("review_scope_incomplete"),
        "names the hold reason: {body}"
    );
    assert!(
        body.contains("已驗證的差異不完整") || body.contains("審查等待中"),
        "waiting notice is bilingual: {body}"
    );
    assert!(
        body.contains(&format!("wefton review assign {id}")),
        "waiting notice names the command that ends it: {body}"
    );
    // The first send had a different author, before the recovery pass
    // resumed as the current worker. The partition wait has the same key.
    let store = f.state.store();
    let earlier = store
        .update("messages", &messages[0].id, None, &mut |row| {
            row.fields
                .insert("from".into(), JsonValue::String(LEAD_ID.into()));
            Ok(Some(row.clone()))
        })
        .unwrap()
        .value;
    assert!(matches!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::Waiting(_)
    ));
    let replayed = store.list("messages", &|_| true).unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].fields, earlier.fields);
}

#[test]
fn t2_one_busy_of_two_reviewers_reads_the_whole_change() {
    // Two eligible reviewers, one busy: one idle seat, so no parts.
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .two_areas
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.agents.set_busy("r3");
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r2".into())]
    );
    assert!(
        review.partitioned_calls.lock().unwrap().is_empty(),
        "one idle reviewer does not partition"
    );
}

#[test]
fn t2_one_reviewer_reads_the_whole_change() {
    // One idle reviewer: no parts, the ordinary single review of the change.
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .two_areas
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.agents.remove_member(PROJECT, "r3");
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r2".into())]
    );
    assert!(
        review.partitioned_calls.lock().unwrap().is_empty(),
        "one reviewer does not partition"
    );
    assert!(
        f.state
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .is_empty(),
        "no waiting_capacity notice"
    );
}

#[test]
fn t2_malformed_complete_scope_does_not_fall_back() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    review
        .malformed_scope
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    assert!(review.calls.lock().unwrap().is_empty());
    assert!(review.partitioned_calls.lock().unwrap().is_empty());
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    assert!(
        messages
            .iter()
            .any(|row| format!("{:?}", row.fields).contains("review_scope_incomplete"))
    );
}

#[test]
fn t2_scope_error_does_not_assign_single_reviewer() {
    let (_f, id, _graph, h, review) = setup_review(LEAD);
    review
        .fail_scope
        .store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch_t2(&h, &id, "any");
    assert!(review.calls.lock().unwrap().is_empty());
    assert!(after_report(&h, PROJECT, &id, WORKER).is_err());
}

#[test]
fn the_answer_names_the_seat_that_got_the_review() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    dispatch_t2(&h, &id, "r3");
    for field in ["reviewerAgentId", "reviewRequestMessageId"] {
        raw_set(&f, &id, field, JsonValue::Null);
    }
    review
        .substitutes
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
}

#[test]
fn t2_task_created_under_off_still_requires_review_after_a_mod_switch() {
    let (f, id, _graph, h, review) = setup_review(LEAD);
    let mut selection = wefton_mods::core::builtin_selection();
    selection.id = "earlier".into();
    selection.mode = "off".into();
    f.state
        .store()
        .update("tasks", &id, None, &mut |task| {
            task.fields.insert("mod".into(), selection.to_json());
            Ok(Some(task.clone()))
        })
        .unwrap();
    dispatch_t2(&h, &id, "any");
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
    assert_eq!(
        *review.calls.lock().unwrap(),
        vec![(id.clone(), "agent:d1".into(), "r2".into())]
    );
    let sent = f
        .state
        .store()
        .list("messages", &|row| row.id.starts_with("auto-review:"))
        .unwrap();
    assert!(sent.is_empty(), "no delivery before review: {sent:?}");
}
