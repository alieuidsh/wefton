use super::run_host_launch_support::RecoveryBinding;
use super::*;

pub(crate) fn build_rig_with_reset(
    fail_records: bool,
    low_disk: bool,
    fresh: Option<(String, String)>,
) -> Rig {
    build_rig_impl(
        fail_records,
        low_disk,
        false,
        fresh,
        default_resources(),
        Fake,
        "openai.codex",
    )
}

pub(crate) fn default_resources() -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(|| {
        format!(
            "cpu {} cores",
            std::thread::available_parallelism().unwrap().get()
        )
    })
}

fn build_rig_with_binding(fail_records: bool, low_disk: bool, binding: RecoveryBinding) -> Rig {
    build_rig_impl(
        fail_records,
        low_disk,
        false,
        None,
        default_resources(),
        binding,
        "openai.codex",
    )
}

#[test]
fn production_recovery_settles_reply_through_run_host() {
    let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
    let outcome = rig.session.run_host(&step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");
    let staged = rig
        .state
        .project
        .list("reply-settlements", &|_| true)
        .unwrap();
    assert_eq!(
        staged.len(),
        1,
        "production stage_reply persists one staged reply"
    );
    assert_eq!(
        staged[0].fields.get("settled"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        staged[0].fields.get("reply"),
        Some(&JsonValue::String(REPLY.into()))
    );
    let settled = rig
        .state
        .project
        .list("settled-replies", &|_| true)
        .unwrap();
    assert_eq!(
        settled.len(),
        1,
        "production settle_reply persists one settled reply"
    );
    assert_eq!(
        settled[0].fields.get("reply"),
        Some(&JsonValue::String(REPLY.into()))
    );
}

#[test]
fn rootfail_early_quota_replays_from_checkpoint_before_notice() {
    let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
    rig.set_sender("human:test");
    let answer = "draft before the quota stop";
    rig.script_turn(tc::TurnResult {
        ok: false,
        status: tc::TurnStatus::Failed,
        reply: Some(answer.into()),
        reason: Some("quota".into()),
        failure_class: Some(tc::FailureClass::QuotaExhausted),
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: vec![],
        turn_id: "scripted".into(),
        runtime_session_id: "scripted".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: vec![],
        duration_ms: 1,
        exit_code: Some(1),
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
        refusals: vec![],
    });
    let store = &rig.state.project;
    let text = |value: &str| JsonValue::String(value.into());
    store
        .update("messages", "m1", None, &mut |row| {
            row.fields.extend([
                ("to".into(), text("a1")),
                ("type".into(), text("TASK_ASSIGN")),
                ("from".into(), text("dispatcher")),
                ("delivery_state".into(), text("QUEUED")),
            ]);
            Ok(None)
        })
        .unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("role".into(), text("worker")),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "retry-stop",
            &InsertRecord {
                id: "after-keep".into(),
                fields: [("armed".into(), JsonValue::Bool(true))].into(),
            },
        )
        .unwrap();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = rig.session.run_host(&step_request("human:test"));
    }));
    assert!(
        stopped.is_err(),
        "the host must reach the checkpoint before settlement"
    );
    let pending = store.list_page("turn-intents", "", 2).unwrap();
    assert_eq!(
        pending[0].fields.get("reply"),
        Some(&JsonValue::String(answer.into()))
    );
    assert!(
        store
            .list_page("settled-replies", "", 2)
            .unwrap()
            .is_empty()
    );
    assert!(rig.sent_envelopes().is_empty());
    for _ in 0..2 {
        rig.session.register_pending_reports("p1").unwrap();
    }
    let settled = store.list_page("settled-replies", "", 2).unwrap();
    assert!(
        settled.is_empty(),
        "quota leaves the original request waiting"
    );
    assert_eq!(
        rig.sent_envelopes()
            .iter()
            .filter(|envelope| {
                matches!(envelope.body.get("text"), Some(JsonValue::String(body)) if body.contains(answer))
            })
            .count(),
        1
    );
    assert_eq!(
        store.list_page("turn-intents", "", 2).unwrap().len(),
        1,
        "the checkpoint stays until the original request ends"
    );
}

#[test]
fn rootfail_checkpoint_retries_an_atomic_store_failure_before_settlement() {
    let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
    let store = &rig.state.project;
    store.fail_insert_once("turn-intents");
    rig.session.run_host(&step_request("human:test")).unwrap();
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    assert_eq!(store.list_page("settled-replies", "", 2).unwrap().len(), 1);
    assert_eq!(
        run_rows(&rig)["native-rpc"].fields.get("result"),
        Some(&JsonValue::String("completed".into()))
    );
}

#[test]
fn reply_stage_failure_is_visible_in_run_status() {
    reply_delivery_failure_is_visible("reply-settlements");
}

#[test]
fn reply_settlement_failure_is_visible_in_run_status() {
    reply_delivery_failure_is_visible("settled-replies");
}

#[test]
fn run_status_waits_for_the_kept_answer_when_the_correction_is_missing() {
    for refused in ["reply-settlements", "settled-replies"] {
        let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
        rig.set_sender("dispatcher");
        let store = &rig.state.project;
        store.fail_insert_always(refused);
        rig.session
            .run_host(&step_request("human:test"))
            .unwrap_err();
        // The surviving state when even the corrective write failed.
        let correction = &run_rows(&rig)["reply-delivery"];
        store
            .delete(RECORDS, &correction.id, Some(correction.version))
            .unwrap();
        let run = rig.session.run_status("run1").unwrap();
        assert_eq!(run.status, se::RunStatus::Running, "{refused}");
        assert_eq!(run.reason_code.as_deref(), Some("reply_delivery_pending"));
        assert!(run.ended_at.is_none());
        let listed = rig
            .session
            .agent_runs(Some("a1"), Some("p1"), None, None, false, None)
            .unwrap();
        assert_eq!(listed[0].run.status, se::RunStatus::Running);
        let JsonValue::Object(view) = rig.session.request_status("p1", "m1").unwrap() else {
            panic!()
        };
        assert_eq!(view["state"], JsonValue::String("running".into()));
        store.fail_insert_once("unused");
        let kept = &store.list_page("turn-intents", "", 1).unwrap()[0];
        let receipt = wefton_feature_ports::messages::settled_reply_id(
            text_field(kept, "sessionId"),
            &kept.id,
        );
        // A mismatched request must not unblock the run. A matching receipt
        // suffices even before the sweep has removed the checkpoint.
        for (message, expected) in [
            ("other", se::RunStatus::Running),
            ("m1", se::RunStatus::Done),
        ] {
            store
                .insert(
                    "settled-replies",
                    &InsertRecord {
                        id: receipt.clone(),
                        fields: [("message_id".into(), JsonValue::String(message.into()))].into(),
                    },
                )
                .unwrap();
            assert_eq!(rig.session.run_status("run1").unwrap().status, expected);
            store.delete("settled-replies", &receipt, None).unwrap();
        }
        for _ in 0..2 {
            rig.session.register_pending_reports("p1").unwrap();
        }
        let run = rig.session.run_status("run1").unwrap();
        assert_eq!(run.status, se::RunStatus::Done, "{run:?}");
        assert_eq!(store.list_page("settled-replies", "", 2).unwrap().len(), 1);
        assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    }
}

fn reply_delivery_failure_is_visible(collection: &str) {
    let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("from".into(), JsonValue::String("dispatcher".into()));
            Ok(None)
        })
        .unwrap();
    rig.state.project.fail_insert_always(collection);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError, "{collection}: {error:?}");
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    let run = rig.session.run_status("run1").unwrap();
    assert_eq!(run.status, se::RunStatus::Failed, "{collection}: {run:?}");
    assert_eq!(run.reason_code.as_deref(), Some("reply_delivery_failed"));
    assert!(
        !rig.sent_envelopes().iter().any(|envelope| {
            envelope.body.get("reason") == Some(&JsonValue::String("reply_delivery_failed".into()))
        }),
        "a saved answer is still recoverable"
    );
    assert_eq!(
        rig.state
            .project
            .list_page("turn-intents", "", 2)
            .unwrap()
            .len(),
        1
    );
    assert!(
        rig.state
            .project
            .list("settled-replies", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn missing_final_reply_names_the_request_and_one_retry_command() {
    let rig = build_rig_with_binding(false, false, RecoveryBinding::Production);
    rig.set_sender("dispatcher");
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("type".into(), JsonValue::String("QUESTION".into()));
            Ok(None)
        })
        .unwrap();
    rig.script_turn(tc::TurnResult {
        ok: true,
        status: tc::TurnStatus::Completed,
        reply: None,
        reason: None,
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: vec![],
        turn_id: "scripted".into(),
        runtime_session_id: "scripted".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: vec![],
        duration_ms: 1,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
        refusals: vec![],
    });
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    let notices = rig.sent_envelopes();
    assert_eq!(
        rig.session.run_status("run1").unwrap().status,
        se::RunStatus::Failed
    );
    let notices: Vec<_> = notices
        .iter()
        .filter(|e| {
            e.to == "dispatcher"
                && e.body.get("reason") == Some(&JsonValue::String("reply_delivery_failed".into()))
        })
        .collect();
    assert_eq!(notices.len(), 1, "{error:?}");
    let JsonValue::String(text) = &notices[0].body["text"] else {
        panic!()
    };
    assert!(
        text.contains("No final reply") && text.contains("request m1"),
        "{text}"
    );
    assert!(text.contains("wefton message resend --id m1"), "{text}");
    assert_eq!(text.matches("wefton ").count(), 1);
}

#[test]
fn retained_reply_settlement_allows_budget_reset() {
    let rig = retained_usage_rig();
    rig.session.run_host(&step_request("human:test")).unwrap();
    assert_eq!(rig.retained_spawns().len(), 1);
    assert_eq!(
        rig.state
            .project
            .list("settled-replies", &|_| true)
            .unwrap()
            .len(),
        1
    );
    assert_budget_reset(&rig);
}

fn retained_usage_rig() -> Rig {
    build_rig_impl_inner(
        false,
        false,
        true,
        None,
        default_resources(),
        RecoveryBinding::Production,
        "openai.codex",
        true,
    )
}

fn assert_budget_reset(rig: &Rig) {
    use wefton_execution_ports::clock::ClockPort;
    let ledger = wefton_usage::budget::budget_ledger(
        rig.state.clone(),
        rig.agents.clone(),
        rig.owner.clone(),
    );
    let epoch = wefton_usage::budget::reset_budget(
        &ledger,
        "p1",
        "openai.codex",
        "human:test",
        rig.clock.now(),
    )
    .unwrap();
    assert_eq!(epoch.epoch, 1);
}

#[test]
fn retained_terminal_turn_without_reply_is_not_interrupted() {
    let rig = retained_usage_rig();
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    *rig.transport.rate_text.lock().unwrap() = "fixture runtime failure".into();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("turn_not_completed"), "{error:?}");
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    assert!(
        rig.state
            .project
            .list("settled-replies", &|_| true)
            .unwrap()
            .is_empty()
    );
    let graph = service_graph(1).unwrap();
    let services = service_handles(&graph);
    let pass = wefton_sessions::session_command::restart::RecoveryPass {
        state: rig.state.clone(),
        clock: rig.clock.clone(),
        services: &services,
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "fixture".into(),
            data_dir_identity: "fixture".into(),
            project_id: Some("p1".into()),
        },
        root: std::path::Path::new("."),
    };
    assert!(pass.interrupted(None).unwrap().is_empty());
    let mut remaining = Vec::new();
    pass.remaining(None, true, &mut remaining).unwrap();
    assert!(remaining.is_empty());
    assert_budget_reset(&rig);
}

#[test]
fn retained_once_drains_when_run_record_writes_fail() {
    let rig = build_rig_with_retained(true, true);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("an answer without a committed run record cannot settle");
    assert_eq!(reason(&error), Some("turn_answer_checkpoint_failed"));
    assert!(
        rig.state
            .project
            .list_page("turn-intents", "", 1)
            .unwrap()
            .is_empty()
    );
    assert!(rig.settled().is_empty());
    assert_eq!(rig.retained_spawns().len(), 1);
    assert_eq!(
        *rig.transport.drained.lock().unwrap(),
        ["fixture-runtime-session"]
    );
}

#[test]
fn rootfail_refused_early_checkpoint_leaves_no_plain_intent() {
    let rig = build_rig_with_retained(true, true);
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("turn_answer_checkpoint_failed"));
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    assert!(
        rig.state
            .project
            .list_page("turn-intents", "", 1)
            .unwrap()
            .is_empty(),
        "a refused atomic end cannot leave a reply-only intent for recovery"
    );
    assert!(rig.settled().is_empty());
}
