use super::*;

#[test]
fn stall_zero_native_rpc_claimed_tool_timeout() {
    native_rpc_fault(true, false, true);
}

#[test]
fn stall_zero_native_rpc_claimed_model_refusal() {
    native_rpc_fault(false, false, false);
}

#[test]
fn g36_claimed_quota_requeues_without_ending_dispatch() {
    native_rpc_fault(false, true, true);
}

#[test]
fn stall_zero_native_rpc_claimed_model_refusal_of_named_ask_is_terminal() {
    native_rpc_fault(false, false, true);
}

fn native_rpc_fault(tool_hang: bool, quota: bool, named: bool) {
    use wefton_contracts::stall_zero::{CleanupV1, EndClass, ProgressKind};
    use wefton_feature_ports::messages::MessageService;
    use wefton_feature_ports::sessions::SessionService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const REQUESTER: &str = "human:requester";

    let (id, marker) = if tool_hang {
        ("rpc-open-tool", "harness-stall:open-tool")
    } else {
        ("rpc-refused-model", "harness-stall:model-refusal")
    };
    let marker = if quota {
        "harness-fail:rate-limited:quota"
    } else {
        marker
    };
    let fixture = crate::harness::Prod::new_with_stall_rpc();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let state = &fixture.state_inputs().state;
    let timeouts = [
        ("toolMaxMs", 1000),
        ("firstEventMs", 7000),
        ("idleMs", 7000),
        ("totalMs", 10000),
    ]
    .map(|(k, v)| (k.into(), JsonValue::Number(JsonNumber::Unsigned(v))));
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "limits".into(),
                        JsonValue::Object(
                            [
                                (
                                    "timeouts".into(),
                                    JsonValue::Object(timeouts.clone().into()),
                                ),
                                // No background runner: keep the seed's
                                // opt-out or a CLI child that queues work
                                // starts a detached runner that outlives the
                                // test's temp dir.
                                (
                                    "runner".into(),
                                    JsonValue::Object(
                                        [("auto_start".into(), JsonValue::Bool(false))].into(),
                                    ),
                                ),
                            ]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let handles = fixture.handles();
    let JsonValue::Object(task) = handles
        .create_task(
            PROJECT,
            REQUESTER,
            marker,
            &["Run the task".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task record missing")
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing")
    };
    let mut ask = crate::harness::ext::wefton_command();
    ask.env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            REQUESTER,
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--task-text",
            marker,
            "--request-id",
            id,
        ]);
    if named {
        ask.args(["--model", "gpt-5.6-sol", "--effort", "high"]);
    }
    let asked = ask.output().unwrap();
    assert!(asked.status.success(), "{asked:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&asked.stdout).unwrap();
    let dispatch_id = receipt["dispatchId"].as_str().unwrap();
    let ledger = DispatchLedger::new(state.project_store(PROJECT).unwrap(), PROJECT);
    assert!(ledger.end(dispatch_id).unwrap().is_none());

    let store = state.project_store(PROJECT).unwrap();
    let original = ledger.read_liveness_snapshot(dispatch_id).unwrap().unwrap();
    let message_id = original.dispatch.message_id.as_deref().unwrap();
    let queued = store.get("messages", message_id).unwrap().unwrap();
    let request = crate::harness::sessions::host_request(TARGET, PROJECT, REQUESTER);
    let outcome = handles.run_host(&request);
    assert!(outcome.is_err(), "{outcome:?}");
    if !tool_hang {
        use wefton_contracts::stall_zero::DispatchPhase;
        use wefton_state_ports::stall_zero::{model_dispatch_admit_by, model_request_hold};
        let error = outcome.unwrap_err();
        if named && !quota {
            assert_eq!(
                error.details["requestDisposition"],
                JsonValue::String("named_model_refused".into())
            );
            assert!(
                error.message.contains("--model gpt-5.6-sol --effort high"),
                "{error:?}"
            );
            let terminal = ledger.end(dispatch_id).unwrap().expect("the ask ended");
            assert_eq!(terminal.evidence.class, EndClass::Failed);
            assert_eq!(terminal.evidence.reason, "model_not_found");
            let message = store.get("messages", message_id).unwrap().unwrap();
            assert_eq!(message.fields["seq"], queued.fields["seq"]);
            assert_eq!(
                message.fields["delivery_state"],
                JsonValue::String("FAILED".into())
            );
            let agent = store.get("agents", TARGET).unwrap().unwrap();
            assert!(
                !agent
                    .fields
                    .contains_key(wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD)
            );
            let notices = || {
                store
                    .list("messages", &|row| {
                        row.fields.get("to") == Some(&JsonValue::String(SENDER.into()))
                            && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                        if body.get("inReplyTo") == Some(&JsonValue::String(message_id.into()))
                        && body.get("kind") == Some(&JsonValue::String("model_refusal".into())))
                    })
                    .unwrap()
            };
            let first = notices();
            assert_eq!(first.len(), 1);
            let mut exact = request.clone();
            exact.run_id = terminal.run_id.clone();
            assert!(handles.run_host(&exact).is_err());
            assert_eq!(notices(), first);
            assert_eq!(ledger.event_head().unwrap(), 1);
            return;
        }
        assert_eq!(
            error.details["reason"],
            JsonValue::String(
                if quota {
                    "runtime_quota_held"
                } else {
                    "model_request_paused"
                }
                .into()
            ),
            "{error:?}"
        );
        assert!(ledger.end(dispatch_id).unwrap().is_none());
        let row = ledger.read_liveness_snapshot(dispatch_id).unwrap().unwrap();
        assert_eq!(row.dispatch.phase, DispatchPhase::Queued);
        assert_eq!(row.dispatch.request_id, original.dispatch.request_id);
        assert_eq!(row.dispatch.message_id.as_deref(), Some(message_id));
        assert_eq!(row.dispatch.generation, original.dispatch.generation + 1);
        let message = store.get("messages", message_id).unwrap().unwrap();
        assert_eq!(message.fields["seq"], queued.fields["seq"]);
        assert_eq!(
            message.fields["delivery_state"],
            JsonValue::String("QUEUED".into())
        );
        assert_eq!(ledger.event_head().unwrap(), 0);
        if !quota {
            let agent = store.get("agents", TARGET).unwrap().unwrap();
            assert!(
                model_request_hold(&agent, &message)
                    .unwrap()
                    .contains("fixture refused")
            );
            let mut exact = request.clone();
            exact.run_id = row.dispatch.run_id.clone();
            let retry = handles.run_host(&exact).unwrap_err();
            assert_eq!(
                retry.details["reason"],
                JsonValue::String("model_retirement_hold".into())
            );
            assert_eq!(
                ledger.read_liveness_snapshot(dispatch_id).unwrap().unwrap(),
                row
            );
            assert_eq!(model_dispatch_admit_by(store, &row.dispatch).unwrap(), None);
            let resume = crate::harness::ext::wefton_command()
                .env_clear()
                .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
                .env("WEFTON_DATA_DIR", fixture.data_dir())
                .args([
                    "agent",
                    "resume",
                    TARGET,
                    "--project",
                    PROJECT,
                    "--actor",
                    REQUESTER,
                ])
                .output()
                .unwrap();
            assert!(resume.status.success(), "{resume:?}");
            let renewed = model_dispatch_admit_by(store, &row.dispatch)
                .unwrap()
                .unwrap();
            assert!(renewed >= row.dispatch.admit_by);
            assert_eq!(store.get("messages", message_id).unwrap().unwrap(), message);
        }
        return;
    }
    let reason = "timeout_tool";
    let end = ledger
        .end(dispatch_id)
        .unwrap()
        .unwrap_or_else(|| panic!("no end: {outcome:?}"));
    assert_eq!(end.evidence.reason, reason, "{outcome:?}");
    assert_eq!(end.evidence.class, EndClass::TimedOut);
    assert_eq!(end.requester, REQUESTER);
    assert_eq!(end.run_id.as_deref(), receipt["runId"].as_str());
    assert_eq!(end.project_seq, 1);
    let snapshot = ledger.read_liveness_snapshot(dispatch_id).unwrap().unwrap();
    let binding = snapshot.resolved.unwrap();
    assert_eq!(binding.model.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(binding.effort.as_deref(), Some("high"));
    let progress = snapshot.last_progress.unwrap();
    assert_eq!(progress.kind, ProgressKind::ToolStarted);
    assert_eq!(progress.activity_id.as_deref(), Some("build"));
    assert_eq!(progress.source_seq, 1);
    let staged = snapshot
        .staged_timeout
        .expect("timeout must be staged before interrupt");
    assert_eq!(staged.reason, reason);
    assert_eq!(staged.ended_at, end.evidence.ended_at);
    assert!((950..7000).contains(&(staged.ended_at - progress.observed_at)));
    assert_eq!(end.evidence.cleanup, Some(CleanupV1::CleanupUnconfirmed));
    let first = wait(&fixture, REQUESTER, &["--request-id", id]);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(
        first.stdout,
        wait(&fixture, REQUESTER, &["--request-id", id]).stdout
    );
    assert_eq!(ledger.event_head().unwrap(), 1);
    eprintln!(
        "producer=agent ask dispatch={dispatch_id} event=e1 recipient={REQUESTER} reason={reason}"
    );
}
