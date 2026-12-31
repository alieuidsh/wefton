use super::*;

#[test]
fn review_miss_changes_vendor_once() {
    use verdict_harness as h;
    let rig = h::build_rig("wf-review-miss", &h::standard_fixture());
    h::ensure_worker_worktree(&rig);
    h::add_second_reviewer(&rig);

    h::prepare_turn(&rig, h::REVIEWER, "run1", "findings only, no verdict");
    assert!(
        rig.session
            .run_host(&h::step_request(h::REVIEWER, "run1"))
            .is_ok()
    );
    assert!(h::task_reviews(&rig).is_empty(), "miss records no verdict");
    assert_eq!(h::task_state(&rig), "REPORTED");
    // The first miss asks the same reviewer for the line; nothing else moves.
    assert_eq!(h::messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert!(h::rotation_audits(&rig).is_empty(), "asked before changed");
    assert_eq!(h::messages_with_kind(&rig, "review_request").len(), 1);
    h::prepare_turn(&rig, h::REVIEWER, "run2", "still no verdict");
    assert!(
        rig.session
            .run_host(&h::step_request(h::REVIEWER, "run2"))
            .is_ok()
    );
    assert!(h::task_reviews(&rig).is_empty(), "miss records no verdict");
    let rotations = h::rotation_audits(&rig);
    assert_eq!(rotations.len(), 1, "one rotation audit");
    let task = h::task_row(&rig);
    let new_reviewer = match task.fields.get("reviewerAgentId") {
        Some(JsonValue::String(reviewer)) => reviewer.clone(),
        other => panic!("rotation assigns a new reviewer: {other:?}"),
    };
    assert_eq!(new_reviewer, h::REVIEWER2);
    let new_request = match task.fields.get("reviewRequestMessageId") {
        Some(JsonValue::String(request)) => request.clone(),
        other => panic!("rotation issues a new request: {other:?}"),
    };
    assert_ne!(new_request, h::REQ);
    let tried = match task.fields.get("reviewTriedReviewers") {
        Some(JsonValue::Array(tried)) => tried.clone(),
        other => panic!("tried reviewers are persisted: {other:?}"),
    };
    assert!(tried.contains(&JsonValue::String(h::REVIEWER.into())));
    // Tried vendors are scoped per review set
    // (revision + part), not only task-wide.
    let by_set = match task.fields.get("reviewTriedBySet") {
        Some(JsonValue::Object(by_set)) => by_set.clone(),
        other => panic!("per-set tried map is persisted: {other:?}"),
    };
    let set_key = "1:_single";
    let entry = match by_set.get(set_key) {
        Some(JsonValue::Object(entry)) => entry.clone(),
        other => panic!("per-set entry {set_key} exists: {other:?}"),
    };
    let set_reviewers = match entry.get("reviewers") {
        Some(JsonValue::Array(reviewers)) => reviewers.clone(),
        other => panic!("per-set reviewers exist: {other:?}"),
    };
    assert!(set_reviewers.contains(&JsonValue::String(h::REVIEWER.into())));
    let requests = h::messages_with_kind(&rig, "review_request");
    assert_eq!(requests.len(), 2, "original plus rotated request");
    let rotated = requests
        .iter()
        .find(|row| row.id == new_request)
        .expect("rotated request exists");
    assert_eq!(
        rotated.fields.get("to"),
        Some(&JsonValue::String(h::REVIEWER2.into()))
    );
    let body = h::message_body(rotated);
    assert_eq!(
        body.get("taskId"),
        Some(&JsonValue::String(h::TASK.into())),
        "same scope task"
    );
    assert_eq!(
        body.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "same scope revision"
    );
    let runs = h::project_store(&rig).list("runs", &|_| true).unwrap();
    assert!(
        runs.iter().any(|run| {
            run.fields.get("agentId") == Some(&JsonValue::String(h::REVIEWER2.into()))
                && run.fields.get("requestMessageId")
                    == Some(&JsonValue::String(new_request.clone()))
        }),
        "different vendor actually starts"
    );
    let replacement = runs
        .iter()
        .find(|run| run.fields.get("requestMessageId") == Some(&text(&new_request)))
        .unwrap();
    let JsonValue::String(id) = &replacement.fields["runId"] else {
        panic!()
    };
    h::prepare_turn(&rig, h::REVIEWER2, id, "QUESTION: where is the log?");
    let replacement_outcome = rig.session.run_host(&h::step_request(h::REVIEWER2, id));
    assert!(
        replacement_outcome.is_ok(),
        "replacement turn launches via the session path: {:?}",
        replacement_outcome.err()
    );
    assert!(h::task_reviews(&rig).is_empty());
    assert_eq!(h::rotation_audits(&rig).len(), 1, "question never rotates");

    h::prepare_turn(
        &rig,
        h::REVIEWER,
        "run3",
        &format!("VERDICT PASS {}: late", h::TASK),
    );
    let _ = rig.session.run_host(&h::step_request(h::REVIEWER, "run3"));
    assert!(
        h::task_reviews(&rig).is_empty(),
        "late first reply loses to the new generation"
    );
    assert_eq!(h::rotation_audits(&rig).len(), 1, "no second rotation");

    let question_rig = h::build_rig("wf-review-question", &h::standard_fixture());
    h::prepare_turn(
        &question_rig,
        h::REVIEWER,
        "run1",
        "QUESTION: where is the log?",
    );
    assert!(
        question_rig
            .session
            .run_host(&h::step_request(h::REVIEWER, "run1"))
            .is_ok()
    );
    assert!(h::task_reviews(&question_rig).is_empty());
    assert!(
        h::rotation_audits(&question_rig).is_empty(),
        "question never rotates"
    );
    assert!(h::messages_with_kind(&question_rig, "review_no_verdict").is_empty());

    let recorded_rig = h::build_rig("wf-review-recorded", &h::standard_fixture());
    h::prepare_turn(
        &recorded_rig,
        h::REVIEWER,
        "run1",
        &format!("VERDICT PASS {}: clean", h::TASK),
    );
    assert!(
        recorded_rig
            .session
            .run_host(&h::step_request(h::REVIEWER, "run1"))
            .is_ok()
    );
    assert_eq!(h::task_reviews(&recorded_rig).len(), 1);
    assert!(
        h::rotation_audits(&recorded_rig).is_empty(),
        "recorded verdict never rotates"
    );
}

fn terminal_review_rig(tag: &str) -> verdict_harness::Rig {
    let mut fixture = verdict_harness::standard_fixture();
    fixture.real_message_delivery = true;
    fixture.runs_for_reviewer = false;
    let rig = verdict_harness::build_rig(tag, &fixture);
    queue_review_run(&rig, "run1", verdict_harness::REQ);
    rig
}

fn queue_review_run(rig: &verdict_harness::Rig, run: &str, message: &str) {
    use verdict_harness as h;
    h::put(
        h::project_store(rig),
        "runs",
        run,
        [
            ("runId".into(), text(run)),
            ("projectId".into(), text(h::PROJECT)),
            ("agentId".into(), text(h::REVIEWER)),
            ("status".into(), text("queued")),
            ("requestMessageId".into(), text(message)),
        ]
        .into(),
    );
}

fn complete_review_envelope(rig: &verdict_harness::Rig, message: &str) {
    // The fixture sender stores the generated request without delivery metadata.
    verdict_harness::project_store(rig)
        .update("messages", message, None, &mut |row| {
            row.fields.extend([
                ("schema_version".into(), text("1.0")),
                ("priority".into(), text("normal")),
                ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(2))),
                ("queued_at".into(), text("1970-01-01T00:00:01.000Z")),
            ]);
            Ok(None)
        })
        .unwrap();
}

#[test]
fn review_exhaustion_one_leader_event() {
    use verdict_harness as h;
    let rig = terminal_review_rig("wf-review-exhaust");
    h::ensure_worker_worktree(&rig);
    h::add_second_reviewer(&rig);

    // Exhaustion comes from confirmed terminated turns,
    // not completed replies with empty verdicts.
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::Failed);
    h::prepare_turn(&rig, h::REVIEWER, "run1", "no verdict here");
    let _ = rig.session.run_host(&h::step_request(h::REVIEWER, "run1"));
    let task = h::task_row(&rig);
    let rotated_request = match task.fields.get("reviewRequestMessageId") {
        Some(JsonValue::String(request)) => request.clone(),
        other => panic!("first miss rotates: {other:?}"),
    };
    assert_ne!(rotated_request, h::REQ);
    complete_review_envelope(&rig, &rotated_request);

    let rev2_run = h::project_store(&rig)
        .list("runs", &|_| true)
        .unwrap()
        .into_iter()
        .find(|run| {
            run.fields.get("agentId") == Some(&JsonValue::String(h::REVIEWER2.into()))
                && run.fields.get("requestMessageId")
                    == Some(&JsonValue::String(rotated_request.clone()))
        })
        .and_then(|run| match run.fields.get("runId") {
            Some(JsonValue::String(run_id)) => Some(run_id.clone()),
            _ => None,
        })
        .expect("rotation queues a run for the new vendor");
    *rig.transport.fail_next.lock().unwrap() =
        Some(wefton_contracts::turn_contract::TurnStatus::TimedOut);
    h::prepare_turn(&rig, h::REVIEWER2, &rev2_run, "still nothing");
    let end = rig
        .session
        .run_host(&h::step_request(h::REVIEWER2, &rev2_run))
        .unwrap_err();
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 2, "{end:?}");
    assert!(h::task_reviews(&rig).is_empty(), "no verdict recorded");
    let blockers = h::messages_with_kind(&rig, "review_no_verdict");
    assert_eq!(blockers.len(), 1, "exactly one escalation");
    let body = h::message_body(&blockers[0]);
    assert_eq!(
        body.get("reason"),
        Some(&JsonValue::String("review_vendor_exhausted".into()))
    );
    // Specified exhaustion shape per review set.
    assert_eq!(body.get("task"), Some(&JsonValue::String(h::TASK.into())));
    assert_eq!(
        body.get("revision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert!(
        matches!(body.get("parts"), Some(JsonValue::Array(_))),
        "exhaustion names unresolved parts"
    );
    assert!(
        matches!(body.get("triedVendors"), Some(JsonValue::Array(_))),
        "exhaustion names tried vendors"
    );
    assert_eq!(
        body.get("next"),
        Some(&JsonValue::String("assign_or_stop".into()))
    );
    match body.get("text") {
        Some(JsonValue::String(text)) => {
            assert!(text.contains("no eligible vendor"), "{text}");
            assert!(text.contains("已無可用審查廠商"), "{text}");
            assert!(text.contains(h::TASK), "{text}");
        }
        other => panic!("escalation is bilingual: {other:?}"),
    }
    assert_eq!(
        blockers[0].fields.get("type"),
        Some(&JsonValue::String("BLOCKER".into()))
    );
    let task = h::task_row(&rig);
    assert_eq!(
        task.fields.get("reviewExhaustedRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "exhaustion freezes the set"
    );
    let requests = h::messages_with_kind(&rig, "review_request");
    assert_eq!(requests.len(), 2, "zero extra launches after exhaustion");
    assert!(h::rework_round(&rig).is_none(), "zero charges");

    for row in h::project_store(&rig).list("messages", &|_| true).unwrap() {
        let is_review = row.fields.get("body").and_then(|body| match body {
            JsonValue::Object(body) => body.get("kind"),
            _ => None,
        }) == Some(&JsonValue::String("review_request".into()));
        if is_review {
            h::project_store(&rig)
                .update("messages", &row.id, None, &mut |record| {
                    record.fields.insert(
                        "queued_at".into(),
                        JsonValue::String("2020-01-01T00:00:00.000Z".into()),
                    );
                    Ok(None)
                })
                .unwrap();
        }
    }

    let root = h::rig_root(&rig);
    if windows_runner_turns_unavailable(&root, h::PROJECT) {
        return;
    }
    for _ in 0..2 {
        let output = crate::harness::ext::run_wefton(
            &root,
            &[
                "runner",
                "run",
                "--project",
                h::PROJECT,
                "--actor",
                "human:operator",
                "--once",
            ],
        );
        assert!(
            output.status.success(),
            "runner timers run: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let blockers = h::messages_with_kind(&rig, "review_no_verdict");
    assert_eq!(blockers.len(), 1, "timers send no duplicate escalation");
    let timer_alerts: Vec<_> = h::project_store(&rig)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("kind"),
                _ => None,
            }) == Some(&JsonValue::String("timer_alert".into()))
        })
        .collect();
    assert!(
        timer_alerts.is_empty(),
        "superseded and exhausted requests get no timer alerts"
    );
    assert_eq!(
        h::messages_with_kind(&rig, "review_request").len(),
        2,
        "timers launch nothing new"
    );

    let timer_root = temp_root();
    let timer_dir = timer_root.path();
    seed_two_area_project(timer_dir);
    let timer_store = project_store(timer_dir);
    let timer_first = assign_part(timer_dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let timer_req_a = timer_first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let timer_second = assign_part(timer_dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let timer_req_b = timer_second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    for request in [&timer_req_a, &timer_req_b] {
        timer_store
            .update("messages", request, None, &mut |record| {
                record.fields.insert(
                    "queued_at".into(),
                    JsonValue::String("2020-01-01T00:00:00.000Z".into()),
                );
                Ok(None)
            })
            .unwrap();
    }
    {
        use wefton_state_ports::store::InsertRecord;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("project_id".into(), text(PROJECT));
        fields.insert("message_id".into(), text("exhaustion-marker"));
        fields.insert("from".into(), text(REVIEWER_A));
        fields.insert("to".into(), text("agent:lead1"));
        fields.insert("type".into(), text("BLOCKER"));
        fields.insert("task_id".into(), text(TASK_PASS));
        fields.insert(
            "body".into(),
            JsonValue::Object(
                [
                    ("kind".into(), text("review_no_verdict")),
                    ("taskId".into(), text(TASK_PASS)),
                    ("task".into(), text(TASK_PASS)),
                    (
                        "revision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    (
                        "parts".into(),
                        JsonValue::Array(vec![text("p1"), text("p2")]),
                    ),
                    ("tried".into(), text("emca")),
                    ("triedVendors".into(), JsonValue::Array(vec![text("emca")])),
                    ("next".into(), text("assign_or_stop")),
                    ("reason".into(), text("review_vendor_exhausted")),
                    ("text".into(), text("exhausted")),
                ]
                .into(),
            ),
        );
        fields.insert("delivery_state".into(), text("QUEUED"));
        timer_store
            .insert(
                "messages",
                &InsertRecord {
                    id: "exhaustion-marker".into(),
                    fields,
                },
            )
            .unwrap();
        // The runner binds exhaustion to the active generation
        // via the task flag (single bounded get, no message scan).
        timer_store
            .update("tasks", TASK_PASS, None, &mut |record| {
                record.fields.insert(
                    "reviewExhaustedRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                );
                record.fields.insert(
                    "reviewExhaustedParts".into(),
                    JsonValue::Array(vec![text("p1"), text("p2")]),
                );
                Ok(None)
            })
            .unwrap();
    }
    for _ in 0..2 {
        let output = run(
            timer_dir,
            &[
                "runner",
                "run",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
                "--once",
            ],
        );
        assert!(
            output.status.success(),
            "installed runner runs: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let timer_alerts: Vec<_> = timer_store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("kind"),
                _ => None,
            }) == Some(&text("timer_alert"))
        })
        .collect();
    assert!(
        timer_alerts.is_empty(),
        "installed runner suppresses superseded and exhausted timer alerts"
    );
    // An explicit reassignment starts a new generation and
    // clears the exhaustion freeze, so timers fire for the new request. A
    // single (non-part) assignment overwrites the latest single fields and
    // clears the flag without touching the parts manifest.
    let renewed = json(successful(
        timer_dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
            "--json",
        ],
    ));
    let renewed_request = renewed["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    timer_store
        .update("messages", &renewed_request, None, &mut |record| {
            record.fields.insert(
                "queued_at".into(),
                JsonValue::String("2020-01-01T00:00:00.000Z".into()),
            );
            Ok(None)
        })
        .unwrap();
    let output = run(
        timer_dir,
        &[
            "runner",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--once",
        ],
    );
    assert!(
        output.status.success(),
        "installed runner runs after reassignment: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let task = timer_store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        !task.fields.contains_key("reviewExhaustedRevision"),
        "explicit reassignment clears the exhaustion freeze"
    );
    let new_alerts: Vec<_> = timer_store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&text("timer_alert"))
                    && body.get("itemId") == Some(&text(&renewed_request)))
        })
        .collect();
    assert!(
        !new_alerts.is_empty(),
        "new generation timers fire after the freeze clears"
    );
}

#[test]
fn idlefalse_review_limit_retries_the_only_reviewer_once() {
    use verdict_harness as h;
    use wefton_contracts::turn_contract::TurnStatus;

    let rig = terminal_review_rig("idlefalse-review-limit");
    h::ensure_worker_worktree(&rig);
    *rig.transport.fail_next.lock().unwrap() = Some(TurnStatus::TimedOut);
    *rig.transport.fail_reason.lock().unwrap() = Some("timeout_idle");
    h::prepare_turn(&rig, h::REVIEWER, "run1", "");
    assert!(
        rig.session
            .run_host(&h::step_request(h::REVIEWER, "run1"))
            .is_err()
    );
    let retries = h::messages_with_kind(&rig, "verdict_correction");
    assert_eq!(retries.len(), 1, "first limit must queue a retry");
    assert!(h::messages_with_kind(&rig, "review_no_verdict").is_empty());
    assert_eq!(h::task_state(&rig), "REPORTED");
    assert_eq!(
        retries[0].fields.get("delivery_state"),
        Some(&text("QUEUED"))
    );
    assert_eq!(retries[0].fields.get("to"), Some(&text(h::REVIEWER)));
    assert_eq!(retries[0].fields.get("correlation_id"), Some(&text(h::REQ)));
    complete_review_envelope(&rig, &retries[0].id);
    queue_review_run(&rig, "run2", &retries[0].id);
    *rig.transport.fail_next.lock().unwrap() = Some(TurnStatus::TimedOut);
    *rig.transport.fail_reason.lock().unwrap() = Some("timeout_idle");
    h::prepare_turn(&rig, h::REVIEWER, "run2", "");
    let end = rig
        .session
        .run_host(&h::step_request(h::REVIEWER, "run2"))
        .unwrap_err();
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 2, "{end:?}");
    assert_eq!(sent[1].message_id, retries[0].id);
    assert_eq!(h::messages_with_kind(&rig, "verdict_correction").len(), 1);
    assert_eq!(h::messages_with_kind(&rig, "review_no_verdict").len(), 1);
}
