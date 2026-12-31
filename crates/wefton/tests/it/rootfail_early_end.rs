use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use wefton_contracts::turn_contract::{FailureClass, TurnStatus};

fn early_end(reason: &'static str, reply: Option<String>) -> EarlyEnd {
    let class = match reason {
        "quota" => Some(FailureClass::QuotaExhausted),
        "rate" => Some(FailureClass::RateLimited),
        "sign_in_required" => Some(FailureClass::AuthFailed),
        _ => None,
    };
    EarlyEnd {
        status: if reason == "timeout_idle" {
            TurnStatus::TimedOut
        } else {
            TurnStatus::Failed
        },
        reason,
        class,
        reply,
    }
}

#[test]
fn rootfail_reviewer_quota_draft_still_records_no_verdict() {
    let rig = build_rig("quota draft", &standard_fixture());
    *rig.transport.early_next.lock().unwrap() = Some(early_end(
        "quota",
        Some(format!("VERDICT PASS {TASK}: draft")),
    ));
    let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    for _ in 0..3 {
        rig.clock.millis.fetch_add(3_600_000, Ordering::SeqCst);
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert_eq!(task_state(&rig), "REPORTED");
    assert!(task_reviews(&rig).is_empty());
    assert!(messages_with_kind(&rig, "review_no_verdict").is_empty());
}

#[test]
fn rootfail_checkpoint_retries_the_evidence_inbox_after_hold_and_miss() {
    let rig = build_rig("unavailable early evidence inbox", &standard_fixture());
    let draft = format!("VERDICT PASS {TASK}: draft");
    *rig.transport.early_next.lock().unwrap() = Some(early_end("quota", Some(draft.clone())));
    rig.messages
        .fail_early_evidence
        .store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request(REVIEWER, "run1"))
        .unwrap_err();
    assert_eq!(error.details["reason"], text("runtime_quota_held"));
    assert!(messages_with_kind(&rig, "review_no_verdict").is_empty());
    let quota = wefton_sessions::runtime_pool_holds::status(
        rig.state.store(),
        rig.clock.millis.load(Ordering::SeqCst),
        &mut || Ok(()),
    )
    .unwrap()
    .quota;
    assert_eq!(quota.len(), 1);

    let store = project_store(&rig);
    for pause in [0, 5_000, 10_000] {
        rig.clock.millis.fetch_add(pause, Ordering::SeqCst);
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    let pending = store.list_page("turn-intents", "", 1).unwrap();
    assert_eq!(pending[0].fields["reply"], text(&draft));
    assert_eq!(pending[0].fields["followedUp"], JsonValue::Bool(true));
    assert_eq!(pending[0].fields["tries"], noun(3));
    assert!(
        rig.recovery.settled.lock().unwrap().is_empty(),
        "still unsettled after the third try"
    );
    assert_eq!(early_notices(&rig, "early-request-held"), 1);
    rig.messages
        .fail_early_evidence
        .store(false, Ordering::SeqCst);
    rig.clock.millis.fetch_add(3_600_000, Ordering::SeqCst);
    for _ in 0..2 {
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    assert_eq!(store.list_page("turn-intents", "", 1).unwrap().len(), 1);
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(
        sent.iter()
            .filter(|input| input.idempotency_key.starts_with("early-answer:"))
            .count(),
        1,
        "the inbox receives the draft once after recovery"
    );
    assert!(task_reviews(&rig).is_empty());
}

fn early_notices(rig: &Rig, reason: &str) -> usize {
    rig.messages
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|input| input.body.get("reason") == Some(&text(reason)))
        .count()
}

#[test]
fn rootfail_check_claims_reads_only_final_settled_replies() {
    let rig = build_rig("settled check claims", &standard_fixture());
    let store = project_store(&rig);
    store
        .update("tasks", TASK, None, &mut |task| {
            task.fields
                .insert("summary".into(), text("CHECK smoke: not run"));
            Ok(None)
        })
        .unwrap();
    let digest = wefton_foundation::sha256_hex(REQ.as_bytes());
    put(
        store,
        "review-records",
        &format!("review_{}", &digest[..32]),
        BTreeMap::from([
            ("request_id".into(), text(REQ)),
            ("reviewer_agent_id".into(), text(REVIEWER)),
        ]),
    );
    put(
        store,
        "settled-replies",
        "check-reply",
        BTreeMap::from([
            ("project_id".into(), text(PROJECT)),
            ("agent_id".into(), text(REVIEWER)),
            ("message_id".into(), text(REQ)),
            ("reply".into(), text("CHECK smoke: exit 0")),
            ("early".into(), JsonValue::Bool(true)),
        ]),
    );
    let warning = || {
        wefton_feature_ports::task_wait::unrun_checks(
            store,
            &JsonValue::Null,
            &task_row(&rig),
            None,
        )
    };
    assert!(warning().unwrap().contains("smoke"));
    store
        .update("settled-replies", "check-reply", None, &mut |reply| {
            reply.fields.remove("early");
            Ok(None)
        })
        .unwrap();
    assert!(warning().unwrap().contains("smoke"));
    store
        .update("settled-replies", "check-reply", None, &mut |reply| {
            reply.fields.insert("early".into(), JsonValue::Bool(false));
            Ok(None)
        })
        .unwrap();
    assert!(warning().is_none());
}

#[test]
fn rootfail_display_failure_tells_the_leader_the_reply_and_reason_once() {
    let rig = build_rig("draft display unavailable", &standard_fixture());
    std::fs::write(rig.root().join("evidence"), "fixture blocks the directory").unwrap();
    let draft = "unfinished ".repeat(7_000);
    *rig.transport.early_next.lock().unwrap() = Some(early_end("quota", Some(draft)));
    let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
    for pause in [5_000, 10_000, 20_000] {
        rig.clock.millis.fetch_add(pause, Ordering::SeqCst);
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    let sent = rig.transport.sent.lock().unwrap();
    let reply_id = wefton_feature_ports::messages::settled_reply_id(
        &sent[0].runtime_session_id,
        &sent[0].turn_id,
    );
    let (notices, _) = wefton_state_ports::leader_inbox::peek(project_store(&rig), PROJECT);
    let displays: Vec<_> = notices
        .iter()
        .filter(|notice| notice.kind == "reply_evidence_failure")
        .collect();
    assert_eq!(displays.len(), 1, "{notices:?}");
    assert!(displays[0].text.contains(&reply_id), "{displays:?}");
    assert!(
        displays[0].text.contains("evidence_unavailable"),
        "{displays:?}"
    );
}

fn terminal_request(rig: &Rig) {
    let store = project_store(rig);
    store
        .update("messages", REQ, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("INJECTED"));
            Ok(None)
        })
        .unwrap();
    for run in ["run2", "run3"] {
        store.delete("runs", run, None).unwrap();
    }
}

#[test]
fn rootfail_rvq7_quota_held_request_and_inbox_miss() {
    for inbox_fails in [true, false] {
        let rig = build_rig("rvq7 held", &standard_fixture());
        *rig.transport.early_next.lock().unwrap() = Some(early_end(
            "quota",
            Some(format!("VERDICT PASS {TASK}: draft")),
        ));
        rig.messages
            .fail_early_evidence
            .store(inbox_fails, Ordering::SeqCst);
        let error = rig
            .session
            .run_host(&step_request(REVIEWER, "run1"))
            .unwrap_err();
        assert_eq!(error.details["reason"], text("runtime_quota_held"));
        for pause in [5_000, 5_000, 10_000] {
            rig.clock.millis.fetch_add(pause, Ordering::SeqCst);
            rig.session.register_pending_reports(PROJECT).unwrap();
            assert!(rig.recovery.settled.lock().unwrap().is_empty());
            assert_eq!(
                project_store(&rig)
                    .list_page("turn-intents", "", 2)
                    .unwrap()
                    .len(),
                1
            );
        }
        assert_eq!(early_notices(&rig, "early-request-held"), 1);
    }
}

#[test]
fn rootfail_held_assignment_and_review_run_again_and_acknowledge_the_final_answer() {
    for reason in ["quota", "rate", "sign_in_required"] {
        for role in ["worker", "reviewer"] {
            let case = format!("{role} {reason}");
            let mut fixture = standard_fixture();
            fixture.real_message_delivery = true;
            let rig = build_rig(&case, &fixture);
            let store = project_store(&rig);
            ensure_worker_worktree(&rig);
            if role == "worker" {
                store
                    .update("agents", REVIEWER, None, &mut |row| {
                        row.fields.insert("role".into(), text(role));
                        Ok(None)
                    })
                    .unwrap();
                store
                    .update("tasks", TASK, None, &mut |row| {
                        row.fields.insert("state".into(), text("IN_PROGRESS"));
                        row.fields.insert("assignee".into(), text(REVIEWER));
                        row.fields.remove("reviewCopy");
                        row.fields.remove("reviewRequestMessageId");
                        Ok(None)
                    })
                    .unwrap();
                store
                    .update("messages", REQ, None, &mut |row| {
                        row.fields.insert("type".into(), text("TASK_ASSIGN"));
                        row.fields.insert(
                            "body".into(),
                            JsonValue::Object(
                                [("text".into(), text("Finish the assignment"))].into(),
                            ),
                        );
                        Ok(None)
                    })
                    .unwrap();
            } else {
                add_second_reviewer(&rig);
            }
            let draft = format!("VERDICT FAIL {TASK}: unfinished draft");
            *rig.transport.early_next.lock().unwrap() = Some(early_end(reason, Some(draft)));
            rig.messages
                .fail_early_evidence
                .store(true, Ordering::SeqCst);
            let error = rig
                .session
                .run_host(&step_request(REVIEWER, "run1"))
                .unwrap_err();
            let expected = match reason {
                "quota" => "runtime_quota_held",
                "rate" => "turn_not_completed",
                _ => "sign_in_required",
            };
            assert_eq!(
                error.details.get("reason"),
                Some(&text(expected)),
                "{case}: {error:?}"
            );
            if reason == "rate" {
                assert_eq!(
                    error.details.get("failure_class"),
                    Some(&text("rate_limited")),
                    "{case}"
                );
            }
            let delivery =
                || store.get("messages", REQ).unwrap().unwrap().fields["delivery_state"].clone();
            for pause in [5_000, 5_000, 10_000, 20_000] {
                rig.clock.millis.fetch_add(pause, Ordering::SeqCst);
                rig.session.register_pending_reports(PROJECT).unwrap();
                assert_eq!(
                    delivery(),
                    text("QUEUED"),
                    "{case}: request remained in the real queue"
                );
                assert!(
                    store
                        .list_page("settled-replies", "", 2)
                        .unwrap()
                        .is_empty(),
                    "{case}"
                );
            }
            assert_eq!(early_notices(&rig, "early-request-held"), 1, "{case}");
            assert_eq!(early_notices(&rig, "QUOTA_WAIT"), 0, "{case}");
            let checkpoint = store.list_page("turn-intents", "", 2).unwrap();
            assert_eq!(checkpoint.len(), 1, "{case}");
            assert_eq!(rig.transport.sent.lock().unwrap().len(), 1, "{case}");

            // The fixture clock clears the quota/rate deadline. The transport
            // returns a completed reply on the next attempt (sign-in restored).
            rig.clock
                .millis
                .fetch_add(100 * 3_600_000, Ordering::SeqCst);
            let inbox_still_down = reason == "quota" && role == "worker";
            rig.messages
                .fail_early_evidence
                .store(inbox_still_down, Ordering::SeqCst);
            rig.session.register_pending_reports(PROJECT).unwrap();
            assert_eq!(
                store.list_page("turn-intents", "", 2).unwrap().len(),
                1,
                "{case}: evidence delivery is not settlement"
            );
            let final_reply = if role == "reviewer" {
                format!("VERDICT PASS {TASK}: finished review")
            } else {
                "The assignment is finished.".into()
            };
            *rig.transport.reply.lock().unwrap() = final_reply.clone();
            if reason == "sign_in_required" {
                // Simulate `wefton login <vendor>` restoring sign-in so the
                // runner releases the `State::Held` request before `run2`.
                let lock =
                    wefton_state_ports::store::project_lock::ProjectLock::acquire(store, PROJECT)
                        .unwrap();
                let msg = store.get("messages", REQ).unwrap().unwrap();
                let mut writes = Vec::new();
                wefton_messages::request::commit_request(
                    store,
                    &lock,
                    &msg,
                    wefton_contracts::request::Event::HoldOver,
                    rig.clock.millis.load(Ordering::SeqCst) as u64,
                    &mut writes,
                )
                .unwrap();
                store.commit_batch(&writes).unwrap();
                lock.release().unwrap();
            }
            let final_turn = rig.session.run_host(&step_request(REVIEWER, "run2"));
            assert!(final_turn.is_ok(), "{case}: {final_turn:?}");
            assert_eq!(delivery(), text("ACKNOWLEDGED"), "{case}");
            let replies = store.list_page("settled-replies", "", 3).unwrap();
            assert_eq!(replies.len(), 1, "{case}");
            assert_eq!(replies[0].fields["reply"], text(&final_reply), "{case}");
            assert_eq!(replies[0].fields["early"], JsonValue::Bool(false), "{case}");
            assert_eq!(replies[0].fields["message_id"], text(REQ), "{case}");
            rig.session.register_pending_reports(PROJECT).unwrap();
            if inbox_still_down {
                assert!(
                    store
                        .get("reply-evidence", &checkpoint[0].id)
                        .unwrap()
                        .is_some(),
                    "{case}: the draft survives a failed inbox after the final answer"
                );
            }
            assert!(
                store
                    .get("turn-intents", &checkpoint[0].id)
                    .unwrap()
                    .is_none(),
                "{case}"
            );
        }
    }
}

#[derive(Debug, PartialEq)]
struct FollowUp {
    worker_continuations: usize,
    review_corrections: usize,
    review_rotations: usize,
    pending_rotations: usize,
    review_exhaustions: usize,
    quota_holds: usize,
    rate_holds: usize,
    notices: Vec<JsonValue>,
}

fn follow_up(role: &str, reason: &'static str, with_text: bool) -> FollowUp {
    let rig = build_rig(role, &standard_fixture());
    let store = project_store(&rig);
    let held = matches!(reason, "quota" | "rate");
    if !held {
        terminal_request(&rig);
    }
    if role == "reviewer" {
        add_second_reviewer(&rig);
        ensure_worker_worktree(&rig);
    } else {
        store
            .update("agents", REVIEWER, None, &mut |row| {
                row.fields.insert("role".into(), text(role));
                Ok(None)
            })
            .unwrap();
        store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("state".into(), text("IN_PROGRESS"));
                row.fields.insert("assignee".into(), text(REVIEWER));
                row.fields.remove("reviewCopy");
                row.fields.remove("reviewRequestMessageId");
                Ok(None)
            })
            .unwrap();
        store
            .update("messages", REQ, None, &mut |row| {
                row.fields.insert(
                    "body".into(),
                    JsonValue::Object([("text".into(), text("please work on this task"))].into()),
                );
                Ok(None)
            })
            .unwrap();
    }
    // The text looks actionable to every parser. No line is final.
    let draft = format!(
        "VERDICT PASS {TASK}: draft\nTASK_REPORT {TASK}: COMPLETE draft\nDISPATCH {TASK}: seat worker-1; tier T1; review none; reviewer any"
    );
    *rig.transport.early_next.lock().unwrap() =
        Some(early_end(reason, with_text.then(|| draft.clone())));
    let mut request = step_request(REVIEWER, "run1");
    request.write = role != "dispatcher";
    let result = rig.session.run_host(&request);
    assert!(result.is_err(), "{role} {reason}: {result:?}");
    assert_eq!(
        rig.transport.sent.lock().unwrap().len(),
        1,
        "{role} {reason}: {result:?}"
    );
    for _ in 0..2 {
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert!(task_reviews(&rig).is_empty(), "{role} {reason}");
    assert_eq!(
        task_state(&rig),
        if role == "reviewer" {
            "REPORTED"
        } else {
            "IN_PROGRESS"
        }
    );
    assert_eq!(task_row(&rig).fields["reportRevision"], noun(1));
    if role == "dispatcher" {
        assert_eq!(
            task_row(&rig).fields.get("assignee"),
            Some(&text(REVIEWER)),
            "{role} {reason}"
        );
        assert_eq!(
            store
                .list("dispatch-applied", &|_| true)
                .map(|rows| rows.len())
                .unwrap_or(0),
            0,
            "{role} {reason}"
        );
    }
    assert_eq!(
        store.list_page("turn-intents", "", 1).unwrap().len(),
        usize::from(held),
        "{role} {reason}: {result:?}"
    );

    let route_turn = rig.transport.sent.lock().unwrap()[0].turn_id.clone();
    let notice_key = format!("error:{REQ}:{route_turn}");
    let messages = rig.messages.sent.lock().unwrap();
    let evidence: Vec<_> = messages.iter().filter(|input| {
        matches!(input.body.get("text"), Some(JsonValue::String(body)) if body.contains(&draft))
    }).collect();
    assert_eq!(evidence.len(), usize::from(with_text), "{role} {reason}");
    if with_text {
        assert_eq!(evidence[0].to, "agent:lead1");
        assert_eq!(messages[0].idempotency_key, evidence[0].idempotency_key);
    }
    let holds = wefton_sessions::runtime_pool_holds::status(
        rig.state.store(),
        rig.clock.millis.load(Ordering::SeqCst),
        &mut || Ok(()),
    )
    .unwrap();
    FollowUp {
        worker_continuations: messages_with_kind(&rig, "worker_completion").len(),
        review_corrections: messages_with_kind(&rig, "verdict_correction").len(),
        review_rotations: rotation_audits(&rig).len(),
        pending_rotations: usize::from(
            store
                .get("review-rotation-pending", REQ)
                .unwrap()
                .is_some_and(|row| row.fields.get("done") != Some(&JsonValue::Bool(true))),
        ),
        review_exhaustions: messages_with_kind(&rig, "review_no_verdict").len(),
        quota_holds: holds.quota.len(),
        rate_holds: holds.rate.len(),
        notices: messages
            .iter()
            .filter(|input| {
                input.idempotency_key == notice_key
                    || input.idempotency_key == format!("error:{REQ}")
                    || input.idempotency_key.starts_with(&format!("error:{REQ}:"))
            })
            .map(|input| input.body["reason"].clone())
            .collect(),
    }
}

/// The reviewer's brief probes, permanent: one early turn with a draft that
/// looks actionable, then the next turn's prompt. Returns that prompt after
/// asserting the draft changed nothing at the other readers.
fn brief_after_early_end(role: &str, reason: &'static str, draft: &str) -> String {
    let context = format!("{role} {reason}");
    let rig = build_rig("early brief", &standard_fixture());
    let store = project_store(&rig);
    if role == "reviewer" {
        ensure_worker_worktree(&rig);
    } else {
        store
            .update("agents", REVIEWER, None, &mut |row| {
                row.fields.insert("role".into(), text(role));
                Ok(None)
            })
            .unwrap();
        store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("state".into(), text("IN_PROGRESS"));
                row.fields.insert("assignee".into(), text(REVIEWER));
                row.fields.remove("reviewCopy");
                row.fields.remove("reviewRequestMessageId");
                Ok(None)
            })
            .unwrap();
        store
            .update("messages", REQ, None, &mut |row| {
                row.fields.insert(
                    "body".into(),
                    JsonValue::Object([("text".into(), text("please work on this task"))].into()),
                );
                Ok(None)
            })
            .unwrap();
        if role == "worker" {
            ensure_worker_worktree(&rig);
        }
    }
    *rig.transport.early_next.lock().unwrap() = Some(early_end(reason, Some(draft.to_string())));
    rig.messages
        .fail_early_evidence
        .store(true, Ordering::SeqCst);
    let mut first = step_request(REVIEWER, "run1");
    first.write = role != "dispatcher";
    let _ = rig.session.run_host(&first);
    // The draft stays kept, marked early, for the evidence retry.
    let pending = store.list_page("turn-intents", "", 1).unwrap();
    assert_eq!(pending.len(), 1, "{context}");
    assert_eq!(pending[0].fields["reply"], text(draft), "{context}");
    assert_eq!(
        pending[0].fields.get("early"),
        Some(&JsonValue::Bool(true)),
        "{context}"
    );
    rig.clock
        .millis
        .fetch_add(100 * 3_600_000, Ordering::SeqCst);
    if role == "reviewer" {
        // A correction ask routes to the run bound to it.
        prepare_turn(&rig, REVIEWER, "run2", "");
    }
    let mut second = step_request(REVIEWER, "run2");
    second.write = role != "dispatcher";
    let _ = rig.session.run_host(&second);
    let sent = rig.transport.sent.lock().unwrap();
    assert!(sent.len() >= 2, "{context}: no second turn was sent");
    sent[1].text.to_string()
}

#[test]
fn rootfail_early_verdict_draft_is_quoted_not_confirmed_in_next_brief() {
    for reason in [
        "quota",
        "rate",
        "timeout_idle",
        "process_exited",
        "IncompleteReply",
    ] {
        let draft = format!("VERDICT PASS {TASK}: draft");
        let prompt = brief_after_early_end("reviewer", reason, &draft);
        assert!(!prompt.contains("RETRY-VERDICT"), "{reason}: {prompt}");
        assert!(!prompt.contains("already wrote a verdict"), "{reason}");
        assert!(prompt.contains("RETRY-DRAFT"), "{reason}: {prompt}");
        assert!(
            prompt.contains(&format!("> VERDICT PASS {TASK}: draft")),
            "{reason}: {prompt}"
        );
    }
}

#[test]
fn rootfail_early_report_draft_is_quoted_not_confirmed_in_next_brief() {
    for reason in [
        "quota",
        "rate",
        "timeout_idle",
        "process_exited",
        "IncompleteReply",
    ] {
        let draft = format!("TASK_REPORT {TASK}: COMPLETE draft");
        let prompt = brief_after_early_end("worker", reason, &draft);
        assert!(!prompt.contains("RETRY-REPLY"), "{reason}: {prompt}");
        assert!(!prompt.contains("confirm it, do not redo"), "{reason}");
        assert!(prompt.contains("RETRY-DRAFT"), "{reason}: {prompt}");
        assert!(
            prompt.contains(&format!("> TASK_REPORT {TASK}: COMPLETE draft")),
            "{reason}: {prompt}"
        );
    }
}

#[test]
fn rootfail_early_dispatch_draft_dispatches_nothing_and_briefs_nothing() {
    for reason in [
        "quota",
        "rate",
        "timeout_idle",
        "process_exited",
        "IncompleteReply",
    ] {
        let draft = format!("DISPATCH {TASK}: seat worker-1; tier T1; review none; reviewer any");
        let prompt = brief_after_early_end("dispatcher", reason, &draft);
        assert!(!prompt.contains("RETRY-"), "{reason}: {prompt}");
    }
}

#[test]
fn rootfail_early_end_follow_up_is_independent_of_text() {
    let cases = [
        "quota",
        "rate",
        "timeout_idle",
        "process_exited",
        "IncompleteReply",
    ];
    for role in ["reviewer", "worker", "dispatcher"] {
        for reason in cases {
            let context = format!("{role} {reason}");
            let silent = follow_up(role, reason, false);
            assert_eq!(follow_up(role, reason, true), silent, "{context}");
            assert_eq!(
                silent.quota_holds,
                usize::from(reason == "quota"),
                "{context}"
            );
            assert_eq!(
                silent.rate_holds,
                usize::from(reason == "rate"),
                "{context}"
            );
            assert_eq!(
                silent.worker_continuations,
                usize::from(role == "worker" && reason == "IncompleteReply"),
                "{context}"
            );
            assert_eq!(
                silent.review_corrections,
                usize::from(
                    role == "reviewer" && matches!(reason, "IncompleteReply" | "timeout_idle")
                ),
                "{context}"
            );
            assert_eq!(
                silent.review_rotations + silent.pending_rotations + silent.review_exhaustions,
                usize::from(role == "reviewer" && reason == "process_exited"),
                "{context}"
            );
            assert_eq!(
                silent.notices.len(),
                usize::from(
                    !matches!(reason, "quota" | "rate") && silent.worker_continuations == 0
                ),
                "{context}"
            );
        }
    }
}

/// The row the production settlement writes for `settlement`: the reply
/// with the kind of the text beside it.
#[cfg(feature = "test-runtime")]
fn settled_row(
    settlement: &wefton_feature_ports::messages::ReplySettlement,
) -> std::collections::BTreeMap<String, JsonValue> {
    std::collections::BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("agent_id".into(), text(&settlement.agent_id)),
        ("message_id".into(), text(&settlement.message_id)),
        ("turn_id".into(), text(&settlement.turn_id)),
        ("session_id".into(), text(&settlement.runtime_session_id)),
        ("reply".into(), text(&settlement.reply)),
        ("early".into(), JsonValue::Bool(settlement.early)),
        (
            "addressed_message_ids".into(),
            JsonValue::Array(
                settlement
                    .addressed_message_ids
                    .iter()
                    .map(|id| text(id))
                    .collect(),
            ),
        ),
    ])
}

#[cfg(feature = "test-runtime")]
fn timer_recorded(rig: &Rig) -> bool {
    matches!(
        wefton::runner_command::timer_verdict_retry_for_test(
            &rig.state,
            rig.review.as_ref(),
            PROJECT,
            TASK,
            REQ
        ),
        wefton_agents::runner_svc::timers::VerdictRetry::Recorded
    )
}

/// The reviewer's probe as a test: the draft of a dead turn settles marked
/// as early, and the timer records no verdict from it.
#[cfg(feature = "test-runtime")]
#[test]
fn rootfail_timer_skips_a_dead_turn_draft() {
    for reason in ["process_exited", "IncompleteReply", "timeout_idle"] {
        let rig = build_rig("r7 timer draft", &standard_fixture());
        let store = project_store(&rig);
        terminal_request(&rig);
        ensure_worker_worktree(&rig);
        let draft = format!("VERDICT PASS {TASK}: draft of a dead turn");
        *rig.transport.early_next.lock().unwrap() = Some(early_end(reason, Some(draft.clone())));
        let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
        let settled = rig.recovery.settled.lock().unwrap().clone();
        assert!(!settled.is_empty(), "{reason}: the draft settles");
        for loss in &settled {
            assert!(loss.early, "{reason}: the draft settlement is marked early");
        }
        for (n, loss) in settled.iter().enumerate() {
            put(
                store,
                "settled-replies",
                &format!("reply:rvq{n}"),
                settled_row(loss),
            );
        }
        assert_eq!(task_state(&rig), "REPORTED", "{reason}");
        assert!(task_reviews(&rig).is_empty(), "{reason}");
        assert!(
            !timer_recorded(&rig),
            "{reason}: the timer must not take a verdict from a dead turn's draft"
        );
        assert!(
            task_reviews(&rig).is_empty(),
            "{reason}: no review recorded"
        );
    }
}

/// A good answer of a turn that ended: its settlement is marked final, and
/// the timer still takes it.
#[cfg(feature = "test-runtime")]
#[test]
fn rootfail_timer_takes_a_final_answer_of_a_turn_that_ended() {
    let rig = build_rig("r7 timer final mark", &standard_fixture());
    ensure_worker_worktree(&rig);
    prepare_turn(
        &rig,
        REVIEWER,
        "run1",
        &format!("VERDICT PASS {TASK}: a finished review"),
    );
    assert!(
        rig.session
            .run_host(&step_request(REVIEWER, "run1"))
            .is_ok()
    );
    let settled = rig.recovery.settled.lock().unwrap().clone();
    assert!(!settled.is_empty(), "a finished turn settles");
    for loss in &settled {
        assert!(!loss.early, "a finished turn settles as final");
    }

    let rig = build_rig("r7 timer final take", &standard_fixture());
    let store = project_store(&rig);
    ensure_worker_worktree(&rig);
    assert!(task_reviews(&rig).is_empty());
    put(
        store,
        "settled-replies",
        "reply:final",
        std::collections::BTreeMap::from([
            ("project_id".into(), text(PROJECT)),
            ("agent_id".into(), text(REVIEWER)),
            ("message_id".into(), text(REQ)),
            ("turn_id".into(), text("run1")),
            ("session_id".into(), text("session1")),
            (
                "reply".into(),
                text(&format!("VERDICT PASS {TASK}: a finished review")),
            ),
            ("early".into(), JsonValue::Bool(false)),
            (
                "addressed_message_ids".into(),
                JsonValue::Array(vec![text(REQ)]),
            ),
        ]),
    );
    assert!(timer_recorded(&rig), "the timer takes a final answer");
    let reviews = task_reviews(&rig);
    assert_eq!(reviews.len(), 1, "one review recorded: {reviews:?}");
    assert_eq!(review_verdict(&reviews[0]), "PASS");
}

/// Evidence that never lands: after the same tries other settlements get, the
/// kept text settles marked as early and the leader hears once what is
/// missing and where the text is.
#[cfg(feature = "test-runtime")]
#[test]
fn rootfail_unlanded_evidence_settles_early_and_tells_once() {
    let rig = build_rig("r7 unlanded evidence", &standard_fixture());
    let store = project_store(&rig);
    terminal_request(&rig);
    ensure_worker_worktree(&rig);
    let draft = format!("VERDICT PASS {TASK}: draft of a dead turn");
    *rig.transport.early_next.lock().unwrap() =
        Some(early_end("process_exited", Some(draft.clone())));
    rig.messages
        .fail_early_evidence
        .store(true, Ordering::SeqCst);
    let _ = rig.session.run_host(&step_request(REVIEWER, "run1"));
    assert_eq!(
        store.list_page("turn-intents", "", 2).unwrap().len(),
        1,
        "the text stays kept"
    );
    assert!(
        rig.recovery.settled.lock().unwrap().is_empty(),
        "the request stays unsettled"
    );
    // A reviewer is told after three tries; before that the row retries.
    for _ in 0..2 {
        rig.clock.millis.fetch_add(3_600_000, Ordering::SeqCst);
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert_eq!(
        store.list_page("turn-intents", "", 2).unwrap().len(),
        1,
        "still kept after two tries"
    );
    assert!(
        rig.recovery.settled.lock().unwrap().is_empty(),
        "still unsettled after two tries"
    );
    rig.clock.millis.fetch_add(3_600_000, Ordering::SeqCst);
    rig.session.register_pending_reports(PROJECT).unwrap();
    let settled = rig.recovery.settled.lock().unwrap().clone();
    assert_eq!(settled.len(), 1, "the third try settles");
    assert!(settled[0].early, "settled marked as early");
    assert_eq!(settled[0].reply, draft, "the kept text settles");
    assert_eq!(settled[0].message_id, REQ, "the request settles");
    assert!(
        store.list_page("turn-intents", "", 2).unwrap().is_empty(),
        "the kept row goes with the settlement"
    );
    let told: Vec<String> = messages_with_kind(&rig, "review_no_verdict")
        .iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .filter(|text| text.contains("settled early as"))
        .collect();
    assert_eq!(told.len(), 1, "the leader hears once: {told:?}");
    assert!(
        told[0].contains("early evidence missing"),
        "what is missing: {}",
        told[0]
    );
    assert!(
        !told[0].contains("tried again every hour"),
        "no retry is promised: {}",
        told[0]
    );
    for _ in 0..3 {
        rig.clock.millis.fetch_add(3_600_000, Ordering::SeqCst);
        rig.session.register_pending_reports(PROJECT).unwrap();
    }
    assert!(
        rig.recovery.settled.lock().unwrap().len() == 1
            && store.list_page("turn-intents", "", 2).unwrap().is_empty(),
        "nothing more settles"
    );
    let again: Vec<_> = messages_with_kind(&rig, "review_no_verdict")
        .iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .filter(|text| text.contains("settled early as"))
        .collect();
    assert_eq!(again.len(), 1, "told once: {again:?}");
}
