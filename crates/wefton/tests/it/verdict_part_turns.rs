use super::*;

// These direct-host cases model one delivered review, rather than the
// three unrelated queued runs supplied by the general fixture.
fn run_part(
    rig: &Rig,
    agent: &str,
    run: &str,
) -> Result<
    wefton_feature_ports::sessions::SessionHostOutcome,
    wefton_foundation::core_error::WeftonError,
> {
    let store = project_store(rig);
    let rows = store.list("runs", &|row| {
        row.id == run || row.fields.get("runId") == Some(&text(run))
    })?;
    let request = rows
        .iter()
        .find_map(|row| match row.fields.get("requestMessageId") {
            Some(JsonValue::String(id)) => Some(id.clone()),
            _ => None,
        });
    let prior_action = rig.transport.action.lock().unwrap().take();
    let state = rig.state.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        let store = state.project_store(PROJECT).unwrap();
        if let Some(id) = request {
            for stale in ["run2", "run3"] {
                if store
                    .get("runs", stale)
                    .unwrap()
                    .is_some_and(|row| row.fields.get("requestMessageId") == Some(&text(&id)))
                {
                    store.delete("runs", stale, None).unwrap();
                }
            }
            if store.get("messages", &id).unwrap().is_some() {
                store
                    .update("messages", &id, None, &mut |row| {
                        if row.fields.get("delivery_state") == Some(&text("QUEUED")) {
                            row.fields.insert("delivery_state".into(), text("ROUTED"));
                        }
                        Ok(None)
                    })
                    .unwrap();
            }
        }
        if let Some(action) = prior_action {
            action();
        }
    }));
    rig.session.run_host(&step_request(agent, run))
}

#[test]
fn review_parts_both_turns_launch_via_session_path() {
    let rig = build_rig("parts both turns", &standard_fixture());
    add_second_reviewer(&rig);
    let store = project_store(&rig);
    ensure_worker_worktree(&rig);
    assign_original_parts(&rig, store);
    let mut fields = store.get("agents", REVIEWER2).unwrap().unwrap().fields;
    fields.insert("modelId".into(), text("gemini-4-neon"));
    put(store, "agents", "rev3", fields);
    prepare_turn(&rig, REVIEWER, "run1", "findings only, no verdict");
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::Failed);
    let _ = run_part(&rig, REVIEWER, "run1");
    let task = task_row(&rig);
    let JsonValue::String(req) = &task.fields["reviewRequestMessageId"] else {
        panic!()
    };
    let message = store.get("messages", req).unwrap().unwrap();
    let body = message_body(&message);
    assert_eq!(body.get("reviewPart"), Some(&text("p1")));
    assert_eq!(body.get("reviewArea"), Some(&text("docs")));
    let JsonValue::String(id) = &body["reviewRunId"] else {
        panic!()
    };
    let replacement = store.get("runs", id).unwrap().unwrap();
    let JsonValue::String(run_id) = &replacement.fields["runId"] else {
        panic!()
    };
    prepare_turn(
        &rig,
        "rev3",
        run_id,
        &format!("VERDICT PASS {TASK}: accepted"),
    );
    run_part(&rig, "rev3", run_id).unwrap();
    prepare_turn(&rig, REVIEWER2, "run4", "findings only, missing verdict");
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::Failed);
    let _ = run_part(&rig, REVIEWER2, "run4");
    assert_eq!(rotation_audits(&rig).len(), 2);
    assert!(messages_with_kind(&rig, "review_no_verdict").is_empty());
}
#[test]
fn both_original_turns_settle() {
    let rig = build_rig("original parts", &standard_fixture());
    add_second_reviewer(&rig);
    let store = project_store(&rig);
    ensure_worker_worktree(&rig);
    assign_original_parts(&rig, store);
    // First part launches despite single fields holding the second part.
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT PASS {TASK}: docs ok\nCHECK docs: exit 0"),
    );
    assert!(
        run_part(&rig, REVIEWER, "run1").is_ok(),
        "first part turn launches via its manifest entry"
    );
    assert!(
        task_reviews(&rig).is_empty(),
        "first part alone stays pending"
    );
    // Second part launches and settles the set with one outcome.
    prepare_turn(
        &rig,
        REVIEWER2,
        "run4",
        &format!("VERDICT PASS {TASK}: lib ok\nCHECK lib: exit 0"),
    );
    assert!(
        run_part(&rig, REVIEWER2, "run4").is_ok(),
        "second part turn launches"
    );
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "one final outcome: {reviews:?}");
    assert!(
        matches!(&reviews[0],JsonValue::Object(row) if matches!(row.get("checks"),Some(JsonValue::Array(a)) if a.len()==2) && row.get("readOnlyReview")!=Some(&JsonValue::Bool(true))),
        "{reviews:?}"
    );
}

#[test]
fn adopted_part_answer_revises_the_verdict_before_join() {
    let rig = build_rig("adopted part late answer", &standard_fixture());
    add_second_reviewer(&rig);
    let store = project_store(&rig);
    ensure_worker_worktree(&rig);
    assign_original_parts(&rig, store);
    let task = task_row(&rig);
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!()
    };
    let JsonValue::Object(first) = &parts["p1"] else {
        panic!()
    };
    let JsonValue::String(request) = &first["request"] else {
        panic!()
    };
    let request = request.clone();
    let review = rig.review.clone();
    let adopted_request = request.clone();
    *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
        review
            .coordinator
            .record_review(
                TASK,
                "agent:rev1",
                REVIEWER,
                "PASS",
                Some("adopted"),
                Some(&adopted_request),
            )
            .unwrap();
    }));
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT FAIL {TASK}: later observation"),
    );
    rig.session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap();
    let message = store.get("messages", &request).unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    let task = task_row(&rig);
    let JsonValue::Object(verdicts) = &task.fields["reviewPartVerdicts"] else {
        panic!()
    };
    let JsonValue::Object(first) = &verdicts["p1"] else {
        panic!()
    };
    assert_eq!(first.get("verdict"), Some(&text("FAIL")));
    assert!(
        matches!(first.get("summary"), Some(JsonValue::String(s)) if s.contains("later observation"))
    );
    assert!(
        store
            .list("review-part-notes", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert!(messages_with_kind(&rig, "review_part_late").is_empty());
}

#[test]
fn review_terminal_failed_turn_rotates_vendor() {
    // A confirmed failed review turn without a
    // verdict reconciles through the same durable rotation path as a
    // completed miss, via the session path (not a completed reply fixture).
    let rig = build_rig("terminal failed", &standard_fixture());
    ensure_worker_worktree(&rig);
    add_second_reviewer(&rig);
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::Failed);
    // run_host reports the failure, but the miss still rotates.
    let _ = run_part(&rig, REVIEWER, "run1");
    assert!(
        task_reviews(&rig).is_empty(),
        "failed turn records no verdict"
    );
    assert!(
        messages_with_kind(&rig, "verdict_correction").is_empty(),
        "rotation replaces correction for terminal misses"
    );
    let rotations = rotation_audits(&rig);
    assert_eq!(rotations.len(), 1, "one rotation audit");
    let task = task_row(&rig);
    assert_eq!(
        task.fields.get("reviewerAgentId"),
        Some(&text(REVIEWER2)),
        "terminal miss rotates to the other vendor"
    );
    let requests = messages_with_kind(&rig, "review_request");
    assert_eq!(requests.len(), 2, "original plus rotated request");
}

#[test]
fn review_rotation_pending_reconciles_to_runnable_turn() {
    let rig = build_rig("pending reconcile", &standard_fixture());
    ensure_worker_worktree(&rig);
    add_second_reviewer(&rig);
    let store = project_store(&rig);
    assign_original_parts(&rig, store);
    let mut fields = store.get("agents", REVIEWER2).unwrap().unwrap().fields;
    fields.insert("modelId".into(), text("gemini-4-neon"));
    put(store, "agents", "rev3", fields);
    prepare_turn(&rig, REVIEWER, "run1", "findings only, no verdict");
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::Failed);
    let _ = run_part(&rig, REVIEWER, "run1");
    let task = task_row(&rig);
    let JsonValue::String(req) = &task.fields["reviewRequestMessageId"] else {
        panic!()
    };
    let message = store.get("messages", req).unwrap().unwrap();
    let body = message_body(&message);
    let JsonValue::String(id) = &body["reviewRunId"] else {
        panic!()
    };
    let pending = "review-rotation-pending";
    let intent = store
        .list(pending, &|r| {
            r.fields.get("new_request") == Some(&text(req))
        })
        .unwrap()
        .pop()
        .unwrap();
    store.delete("runs", id, None).unwrap();
    store
        .update(pending, &intent.id, None, &mut |r| {
            r.fields.remove("done");
            Ok(None)
        })
        .unwrap();
    assert!(store.get("runs", id).unwrap().is_none());
    // The runner sweep repairs a crash without a subsequent reviewer turn.
    wefton_sessions::session_command::recover_review_rotations(
        &rig.review.services,
        store,
        PROJECT,
    )
    .unwrap();
    let restored = store.get("runs", id).unwrap().unwrap();
    assert_eq!(restored.fields["requestMessageId"], text(req));
    assert_eq!(restored.fields["agentId"], text("rev3"));
    assert_eq!(
        store.get("review-outbox", req).unwrap().unwrap().fields["runId"],
        restored.fields["runId"]
    );
    assert_eq!(
        store.get(pending, &intent.id).unwrap().unwrap().fields["done"],
        JsonValue::Bool(true)
    );
    let JsonValue::String(run_id) = &restored.fields["runId"] else {
        panic!()
    };
    prepare_turn(
        &rig,
        "rev3",
        run_id,
        &format!("VERDICT PASS {TASK}: accepted"),
    );
    run_part(&rig, "rev3", run_id).unwrap();
}

fn assign_original_parts(rig: &Rig, store: &dyn wefton_state_ports::store::StorePort) {
    // Create two independently bound copies through the production coordinator.
    for (part, area, reviewer, run) in [
        ("p1", "docs", REVIEWER, "run1"),
        ("p2", "lib", REVIEWER2, "run4"),
    ] {
        use wefton_review::review::parts;
        let run_id = parts::part_run_row_id(TASK, part, 1);
        store
            .update("tasks", TASK, None, &mut |t| {
                parts::reserve_part(&mut t.fields, 1, part, area, reviewer, &run_id, 1)?;
                Ok(Some(t.clone()))
            })
            .unwrap();
        let assigned = rig
            .review
            .coordinator
            .assign_review(TASK, "human:test", reviewer, None, false, None)
            .unwrap();
        let JsonValue::Object(assigned) = assigned else {
            panic!()
        };
        let JsonValue::String(request) = &assigned["reviewRequestMessageId"] else {
            panic!()
        };
        store
            .update("tasks", TASK, None, &mut |t| {
                let copy = t.fields.get("reviewCopy").cloned();
                parts::finalize_part(
                    &mut t.fields,
                    1,
                    part,
                    reviewer,
                    request,
                    copy.as_ref(),
                    &run_id,
                )?;
                Ok(Some(t.clone()))
            })
            .unwrap();
        for (wrong, revision) in [("unknown", 1), (part, 2)] {
            let wrong_id = parts::part_run_row_id(TASK, wrong, revision);
            let err = wefton_agents::agent_dispatch::queue_review_run_for_part(
                rig.state.as_ref(),
                PROJECT,
                TASK,
                reviewer,
                request,
                "human:test",
                wrong,
                revision,
                &wrong_id,
            )
            .unwrap_err();
            assert_eq!(
                err.details.get("reason"),
                Some(&text("review_run_binding_unconfirmed"))
            );
            assert!(store.get("runs", &wrong_id).unwrap().is_none());
        }
        // Use the actual queued row, with the transport's fixture run name.
        store.delete("runs", run, None).unwrap();
        store
            .update("runs", &run_id, None, &mut |row| {
                assert_eq!(row.fields.get("requestMessageId"), Some(&text(request)));
                row.fields.insert("runId".into(), text(run));
                Ok(None)
            })
            .unwrap();
        store
            .update("review-outbox", request, None, &mut |row| {
                row.fields.insert("runId".into(), text(run));
                Ok(None)
            })
            .unwrap();
    }
}

#[test]
fn both_recording_orders_keep_distinct_checks_and_findings() {
    use std::sync::Arc;
    use wefton_review::review::ledger::{Diagnosis, Finding, FindingFault};
    use wefton_review::review_record::{RecordRequest, record_review, review_recorder};
    use wefton_review_rules::review_directives::{CheckLine, Verdict};
    for order in [["p1", "p2"], ["p2", "p1"]] {
        let rig = build_rig("part evidence", &standard_fixture());
        ensure_worker_worktree(&rig);
        add_second_reviewer(&rig);
        let store = project_store(&rig);
        assign_original_parts(&rig, store);
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            rig.state.clone(),
            PROJECT.into(),
            rig.clock.clone(),
            Arc::new(wefton_process::worktree_git::GitRunAdapter),
        );
        let recorder = review_recorder(
            rig.state.clone(),
            rig.review.services.clone(),
            Arc::new(copies),
        )
        .with_delivery(
            rig.messages.clone(),
            rig.review.services.clone(),
            rig.clock.clone(),
        );
        let task = task_row(&rig);
        let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
            panic!()
        };
        for (index, id) in order.into_iter().chain(order).enumerate() {
            let JsonValue::Object(entry) = &parts[id] else {
                panic!()
            };
            let (JsonValue::String(reviewer), JsonValue::String(request)) =
                (&entry["reviewer"], &entry["request"])
            else {
                panic!()
            };
            let input = RecordRequest {
                task_id: TASK.into(),
                actor: format!("agent:{reviewer}"),
                reviewer_agent_id: reviewer.clone(),
                verdict: Verdict::Pass,
                summary: Some(id.into()),
                artifact: None,
                request_message_id: Some(request.clone()),
                checks: Some(vec![CheckLine {
                    name: id.into(),
                    exit_code: 0,
                }]),
                findings: vec![Finding {
                    id: id.into(),
                    text: format!("observation in {id}"),
                    evidence_ref: id.into(),
                    dimension: None,
                    severity: "low".into(),
                    root_cause_class: "tests".into(),
                    fault: FindingFault::None,
                    diagnosis: Diagnosis::Reported,
                    actor: reviewer.clone(),
                    quote: id.into(),
                    location: id.into(),
                    rule_id: String::new(),
                    acceptance: false,
                    provenance: vec![],
                }],
                read_only_review: None,
            };
            let result = record_review(&recorder, &input).unwrap();
            assert_eq!(result.recorded.is_some(), index > 0);
        }
        for (collection, key, field) in [
            ("review-records", "checks", "name"),
            ("quality-events", "findings", "id"),
        ] {
            let rows = store.list(collection, &|_| true).unwrap();
            assert_eq!(rows.len(), 1);
            let JsonValue::Array(items) = &rows[0].fields[key] else {
                panic!()
            };
            let names = items
                .iter()
                .map(|v| {
                    let JsonValue::Object(row) = v else { panic!() };
                    row[field].clone()
                })
                .collect::<Vec<_>>();
            assert_eq!(names, [text("p1"), text("p2")]);
        }
    }
}

mod session5 {
    use super::*;
    fn seed(extra: bool) -> Rig {
        let rig = build_rig("rotation recovery", &standard_fixture());
        add_second_reviewer(&rig);
        ensure_worker_worktree(&rig);
        let store = project_store(&rig);
        assign_original_parts(&rig, store);
        if extra {
            let mut fields = store.get("agents", REVIEWER2).unwrap().unwrap().fields;
            fields.insert("modelId".into(), text("gemini-4-neon"));
            put(store, "agents", "rev3", fields);
        }
        rig
    }
    fn miss(rig: &Rig, who: &str, run: &str) {
        prepare_turn(rig, who, run, "already submitted");
        // A failed turn has nobody to ask, so it goes straight to rotation.
        *rig.transport.fail_next.lock().unwrap() =
            Some(wefton_contracts::turn_contract::TurnStatus::Failed);
        let _ = run_part(rig, who, run);
    }
    #[test]
    fn mid() {
        let rig = seed(true);
        let JsonValue::Object(parts) = &task_row(&rig).fields["reviewParts"] else {
            panic!()
        };
        let JsonValue::Object(p1) = &parts["p1"] else {
            panic!()
        };
        let JsonValue::String(id) = p1["request"].clone() else {
            panic!()
        };
        let review = rig.review.clone();
        *rig.transport.action.lock().unwrap() = Some(Box::new(move || {
            review
                .coordinator
                .record_review(
                    TASK,
                    "agent:rev1",
                    REVIEWER,
                    "PASS",
                    Some("docs ok"),
                    Some(&id),
                )
                .unwrap();
        }));
        miss(&rig, REVIEWER, "run1");
        miss(&rig, REVIEWER2, "run4");
        assert_eq!(rotation_audits(&rig).len(), 1);
        assert_eq!(task_row(&rig).fields["reviewerAgentId"], text("rev3"));
    }
    #[test]
    fn leader5() {
        let rig = seed(false);
        miss(&rig, REVIEWER, "run1");
        let store = project_store(&rig);
        let mut fields = store.get("agents", REVIEWER2).unwrap().unwrap().fields;
        fields.insert("modelId".into(), text("gemini-4-neon"));
        put(store, "agents", "rev3", fields);
        let assigned = rig
            .review
            .coordinator
            .assign_review(TASK, "human:operator", "rev3", None, false, None)
            .unwrap();
        let JsonValue::Object(row) = assigned else {
            panic!()
        };
        let JsonValue::String(id) = &row["reviewRequestMessageId"] else {
            panic!()
        };
        let message = store.get("messages", id).unwrap().unwrap();
        assert_eq!(message_body(&message)["reviewPart"], text("p1"));
        let task = task_row(&rig);
        assert!(
            matches!(task.fields.get("reviewExhaustedSets"),Some(JsonValue::Array(v)) if v.is_empty())
        );
        assert_eq!(
            store
                .list("runs", &|r| r.fields.get("requestMessageId")
                    == Some(&text(id)))
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn exhausted_review_parts_each_get_a_recoverable_notice() {
        let rig = seed(false);
        miss(&rig, REVIEWER, "run1");
        let notices = messages_with_kind(&rig, "review_no_verdict");
        assert_eq!(notices.len(), 1);
        let first = &notices[0];
        let store = project_store(&rig);
        put(store, "messages-archive", &first.id, first.fields.clone());
        store
            .delete("messages", &first.id, Some(first.version))
            .unwrap();
        miss(&rig, REVIEWER2, "run4");
        let second = messages_with_kind(&rig, "review_no_verdict");
        assert_eq!(
            second.len(),
            1,
            "the second exhausted part needs its own notice"
        );
        let JsonValue::String(body) = &message_body(&second[0])["text"] else {
            panic!()
        };
        assert!(body.contains("--part p2"), "{body}");
        assert_eq!(
            store
                .get("messages-archive", &first.id)
                .unwrap()
                .unwrap()
                .fields,
            first.fields
        );
        assert!(
            matches!(&task_row(&rig).fields["reviewExhaustedSets"],JsonValue::Array(v) if v.len()==2)
        );
    }
    #[test]
    fn send5() {
        let rig = seed(true);
        let store = project_store(&rig);
        let db = rusqlite::Connection::open(
            rig_root(&rig)
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        db.execute_batch("CREATE TRIGGER r6_interrupt BEFORE INSERT ON records WHEN NEW.collection='messages' AND json_extract(NEW.body,'$.body.kind')='review_request' BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
        let original = task_row(&rig).fields["reviewParts"].clone();
        miss(&rig, REVIEWER, "run1");
        assert_eq!(task_row(&rig).fields["reviewParts"], original);
        db.execute_batch("DROP TRIGGER r6_interrupt").unwrap();
        for _ in 0..2 {
            wefton_sessions::session_command::recover_review_rotations(
                &rig.review.services,
                store,
                PROJECT,
            )
            .unwrap();
        }
        assert_eq!(task_row(&rig).fields["reviewerAgentId"], text("rev3"));
        assert_eq!(
            store
                .list("runs", &|r| r.fields.get("agentId") == Some(&text("rev3")))
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .list("review-rotation-pending", &|r| r.fields.get("done")
                    != Some(&JsonValue::Bool(true)))
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn session_retries_join_after_last_part_commit_fault() {
    let hooks = wefton_review::review::loop_sync_hooks::LoopSyncTestHooks {
        fault_after_part_verdict: true,
        ..Default::default()
    };
    let rig = build_rig_hooked("session part retry", &standard_fixture(), hooks);
    add_second_reviewer(&rig);
    let store = project_store(&rig);
    ensure_worker_worktree(&rig);
    assign_original_parts(&rig, store);
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT PASS {TASK}: docs ok"),
    );
    run_part(&rig, REVIEWER, "run1").unwrap();
    prepare_turn(
        &rig,
        REVIEWER2,
        "run4",
        &format!("VERDICT PASS {TASK}: lib ok"),
    );
    let _ = run_part(&rig, REVIEWER2, "run4");
    assert_eq!(
        task_reviews(&rig).len(),
        1,
        "session must finish the join after the injected fault"
    );
    let audits = format!("{:?}", intake_audits(&rig));
    assert!(
        audits.contains("record_failed") && audits.contains("fault after part verdict"),
        "fault must have reached session intake: {audits}"
    );
}
