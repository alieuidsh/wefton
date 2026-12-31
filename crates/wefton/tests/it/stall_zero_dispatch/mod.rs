//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use std::process::{Command, Output};
use wefton_contracts::stall_zero::{
    EventAudienceV1, ProjectEventKind, ProjectEventV1, SCHEMA_VERSION,
};
use wefton_state_ports::stall_zero::DispatchLedger;

const PROJECT: &str = "project_9123456789abcdef0123456789abcdef";

mod native_rpc;

fn wait(fixture: &crate::harness::Prod, actor: &str, args: &[&str]) -> Output {
    wait_in_project(fixture, PROJECT, actor, args)
}

fn wait_in_project(
    fixture: &crate::harness::Prod,
    project: &str,
    actor: &str,
    args: &[&str],
) -> Output {
    crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "wait",
            "--project",
            project,
            "--actor",
            actor,
            "--timeout",
            "1",
            "--json",
        ])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn stall_zero_exact_wait_does_not_turn_unknown_ids_into_observation_timeouts() {
    let fixture = crate::harness::Prod::new();
    fixture.seed_project(PROJECT);
    for selector in ["--dispatch", "--request-id"] {
        let output = wait(&fixture, "human:requester", &[selector, "absent"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        assert!(stderr.contains("dispatch not found"), "{stderr}");
        assert!(stderr.contains("找不到派送"), "{stderr}");
        assert!(stderr.contains("dispatch_not_found"), "{stderr}");
    }
}

#[test]
fn stall_zero_feed_replays_only_addressed_events_with_stable_sequence() {
    let fixture = crate::harness::Prod::new();
    fixture.seed_project(PROJECT);
    let state = &fixture.state_inputs().state;
    let ledger = DispatchLedger::new(state.project_store(PROJECT).unwrap(), PROJECT);
    for (id, recipient) in [("visible", "human:requester"), ("private", "human:other")] {
        ledger
            .append_event(
                ProjectEventV1 {
                    event_id: id.into(),
                    project_seq: 0,
                    schema_version: SCHEMA_VERSION,
                    project: PROJECT.into(),
                    observed_at: 100,
                    kind: ProjectEventKind::Stall,
                    audience: EventAudienceV1 {
                        principals: vec![recipient.into()],
                        owner: false,
                    },
                    dispatch_id: None,
                    result_id: None,
                    prompt_ref: None,
                },
                &[],
            )
            .unwrap();
    }
    let args = ["--for", "events", "--since", "e0"];
    let first = wait(&fixture, "human:requester", &args);
    let restarted = wait(&fixture, "human:requester", &args);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(first.stdout, restarted.stdout);
    let value: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(value["cursor"], "e2");
    let events = value["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event_id"], "visible");
    assert_eq!(events[0]["project_seq"], 1);

    let output = wait(
        &fixture,
        "human:requester",
        &["--for", "events", "--since", "e3"],
    );
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("event cursor ahead"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("事件游標超出目前範圍"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("wait_cursor_ahead"));
}

#[test]
fn stall_zero_feed_rechecks_project_agent_revocation() {
    use wefton_foundation::core_error::JsonValue;
    const ACTOR: &str = "agent_4123456789abcdef0123456789abcdef";
    const OTHER: &str = "agent_5123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_project(PROJECT);
    fixture.seed_message_agents(PROJECT, ACTOR, OTHER);
    let state = &fixture.state_inputs().state;
    let store = state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let actor = format!("agent:{ACTOR}");
    ledger
        .append_event(
            ProjectEventV1 {
                event_id: "agent-feed".into(),
                project_seq: 0,
                schema_version: SCHEMA_VERSION,
                project: PROJECT.into(),
                observed_at: 100,
                kind: ProjectEventKind::Stall,
                audience: EventAudienceV1 {
                    principals: vec![actor.clone()],
                    owner: false,
                },
                dispatch_id: None,
                result_id: None,
                prompt_ref: None,
            },
            &[],
        )
        .unwrap();
    let args = ["--for", "events", "--since", "e0"];
    let output = wait(&fixture, &actor, &args);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("agent-feed"));
    store
        .update("agents", ACTOR, None, &mut |row| {
            row.fields.insert("revoked".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let revoked = wait(&fixture, &actor, &args);
    assert!(!revoked.status.success(), "{revoked:?}");
    assert!(String::from_utf8_lossy(&revoked.stderr).contains("dispatch feed access forbidden"));
    assert!(String::from_utf8_lossy(&revoked.stderr).contains("無權存取派送事件"));
    assert!(String::from_utf8_lossy(&revoked.stderr).contains("dispatch_feed_forbidden"));
    assert!(revoked.stdout.is_empty());
}

#[test]
fn stall_zero_enqueue_and_reply_use_the_production_transactions() {
    transaction_scenario(false, false);
}

#[test]
fn stall_zero_installed_claim_and_ask_run_publish_model_refusal() {
    transaction_scenario(true, false);
}

#[test]
fn settle_ended_dispatch_does_not_report_unsettled() {
    transaction_scenario(false, true);
}

fn transaction_scenario(model_refusal: bool, ended: bool) {
    use wefton_contracts::proto_vocab::{DeliveryState, MessageType};
    use wefton_contracts::stall_zero::{
        DispatchClaimV1, DispatchOrigin, DispatchPhase, DispatchV1, EndClass, TurnEndEvidenceV1,
        TurnSourceV1,
    };
    use wefton_feature_ports::messages::{
        MessageRecovery, MessageService, ReplySettlement, reply_settlement_audit,
    };
    use wefton_foundation::core_error::JsonValue;
    use wefton_messages::msg_send::{SendRequest, enqueue_dispatch, message_sender};
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";

    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    let state = &fixture.state_inputs().state;
    let clock = &fixture.execution_inputs().clock;
    let handles = fixture.handles();
    let sender = message_sender(
        state.clone(),
        handles.clone(),
        wefton_messages::task_lifecycle::task_lifecycle(
            state.clone(),
            handles.clone(),
            handles.clone(),
            clock.clone(),
        ),
        clock.clone(),
    );
    let request = SendRequest {
        project_id: PROJECT.into(),
        from: SENDER.into(),
        to: TARGET.into(),
        message_type: MessageType::Info,
        body: [
            ("kind".into(), JsonValue::String("rework_request".into())),
            (
                "text".into(),
                JsonValue::String("apply the requested correction".into()),
            ),
        ]
        .into(),
        task_id: None,
        response_required: true,
        idempotency_key: "stall-zero-queue-test".into(),
        priority: None,
        context_policy: None,
        actor: format!("agent:{SENDER}"),
    };
    let dispatch = DispatchV1 {
        project: PROJECT.into(),
        dispatch_id: "dispatch-atomic".into(),
        request_id: "request-atomic".into(),
        intent_digest: "atomic".into(),
        requester: request.actor.clone(),
        target: format!("agent:{TARGET}"),
        task_id: None,
        message_id: None,
        run_id: None,
        model: None,
        effort: None,
        parent_id: None,
        origin: DispatchOrigin::Rework,
        grant_requirement: None,
        created_at: 100,
        admit_by: 200,
        generation: 1,
        phase: DispatchPhase::Reserved,
    };
    let store = state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    if !model_refusal {
        ledger.reserve(dispatch.clone(), Vec::new()).unwrap();
        let mut conflicting = dispatch.clone();
        conflicting.intent_digest = "different".into();
        assert!(enqueue_dispatch(&sender, &request, &conflicting).is_err());
        assert!(store.get("message-sequences", PROJECT).unwrap().is_none());
        assert!(store.list("messages", &|_| true).unwrap().is_empty());

        let message = enqueue_dispatch(&sender, &request, &dispatch)
            .unwrap()
            .record;
        assert_eq!(
            enqueue_dispatch(&sender, &request, &dispatch)
                .unwrap()
                .record
                .id,
            message.id
        );
        let source = TurnSourceV1::Message {
            message_id: message.id.clone(),
        };
        let running = ledger
            .compare_and_swap(
                &dispatch.dispatch_id,
                1,
                &mut |row| {
                    row.dispatch.phase = DispatchPhase::Running;
                    row.source = Some(source.clone());
                    Ok(())
                },
                Vec::new(),
            )
            .unwrap();
        let claim = DispatchClaimV1 {
            dispatch: running.dispatch,
            source,
        };
        handles
            .advance_delivery(
                &message.id,
                &format!("agent:{TARGET}"),
                DeliveryState::Routed,
                None,
            )
            .unwrap();
        let addressed = vec![message.id.clone()];
        let reply = ReplySettlement {
            project_id: PROJECT.into(),
            agent_id: TARGET.into(),
            message_id: message.id.clone(),
            turn_id: "turn-atomic".into(),
            runtime_session_id: "thread-atomic".into(),
            reply: "The correction is complete.".into(),
            audit: reply_settlement_audit(
                PROJECT,
                TARGET,
                &message.id,
                "thread-atomic",
                "turn-atomic",
                &addressed,
            )
            .unwrap(),
            early: false,
            addressed_message_ids: addressed,
        };
        let settlement = fixture.production_settlement();
        settlement.stage_reply(&reply).unwrap();
        let evidence = TurnEndEvidenceV1 {
            agent: Some(TARGET.into()),
            turn_id: Some(reply.turn_id.clone()),
            ended_at: 150,
            observed_at: 150,
            class: EndClass::Done,
            reason: "completed".into(),
            need: None,
            cleanup: None,
            reply_ref: None,
            result_ref: None,
            turn_outcome: None,
        };
        if ended {
            use wefton_state_ports::stall_zero::{DispatchFinalizer, FinishChanges};
            let mut timeout = evidence.clone();
            timeout.class = EndClass::TimedOut;
            timeout.reason = "timeout_tool".into();
            ledger
                .finish(
                    &claim.dispatch.dispatch_id,
                    claim.dispatch.generation,
                    timeout,
                    FinishChanges::default(),
                )
                .unwrap();
            assert!(
                settlement
                    .settle_dispatch_reply(&reply, &claim, evidence)
                    .is_err()
            );
            assert!(
                store
                    .list("recovery-unsettled-noticed", &|_| true)
                    .unwrap()
                    .is_empty()
            );
            return;
        }
        let mut invalid = evidence.clone();
        invalid.reason.clear();
        assert!(
            settlement
                .settle_dispatch_reply(&reply, &claim, invalid)
                .is_err()
        );
        assert!(store.list("settled-replies", &|_| true).unwrap().is_empty());
        assert_eq!(
            store.get("messages", &message.id).unwrap().unwrap().fields["delivery_state"],
            JsonValue::String("ROUTED".into()),
        );
        let end = settlement
            .settle_dispatch_reply(&reply, &claim, evidence.clone())
            .unwrap();
        assert_eq!(
            ledger.end(&dispatch.dispatch_id).unwrap(),
            Some(end.clone())
        );
        assert_eq!(end.project_seq, 1);
        assert!(
            store
                .get(
                    "settled-replies",
                    end.evidence.reply_ref.as_deref().unwrap()
                )
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.get("messages", &message.id).unwrap().unwrap().fields["delivery_state"],
            JsonValue::String("ACKNOWLEDGED".into()),
        );
        assert_eq!(
            settlement
                .settle_dispatch_reply(&reply, &claim, evidence)
                .unwrap(),
            end
        );
        assert_eq!(ledger.event_head().unwrap(), 1);
        return;
    }
    let mut invalid_model = dispatch.clone();
    invalid_model.dispatch_id = "dispatch-model-refusal".into();
    invalid_model.request_id = "request-model-refusal".into();
    invalid_model.requester = "human:requester".into();
    invalid_model.run_id = Some("run_3123456789abcdef0123456789abcdef".into());
    invalid_model.model = Some("not-a-catalog-model-stall-zero".into());
    invalid_model.created_at = clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    invalid_model.admit_by = invalid_model.created_at + 60_000;
    let mut invalid_request = request;
    invalid_request.actor.clone_from(&invalid_model.requester);
    invalid_request.idempotency_key = "stall-zero-model-refusal".into();
    let refused_message = enqueue_dispatch(&sender, &invalid_request, &invalid_model)
        .unwrap()
        .record;
    ledger
        .compare_and_swap(
            &invalid_model.dispatch_id,
            1,
            &mut |row| {
                row.dispatch.phase = DispatchPhase::Claimed;
                row.source = Some(TurnSourceV1::Message {
                    message_id: refused_message.id.clone(),
                });
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    activate_stall_zero_effects(&fixture);
    let attempt = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--dispatch",
            &invalid_model.dispatch_id,
        ])
        .output()
        .unwrap();
    assert!(!attempt.status.success(), "{attempt:?}");
    let observed = wait(
        &fixture,
        "human:requester",
        &["--request-id", &invalid_model.request_id],
    );
    assert!(observed.status.success(), "{attempt:?}, {observed:?}");
    let observed: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(observed["end"]["reason"], "model_not_found", "{attempt:?}");
    assert_eq!(observed["end"]["class"], "failed");
    assert_eq!(observed["end"]["project_seq"], 1);
    let JsonValue::Object(task) = handles
        .create_task(
            PROJECT,
            "human:requester",
            "Test the installed ask path",
            &["Return the requested result".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task record missing");
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing");
    };
    let asked = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "agent",
            "ask",
            "--run",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "still-not-a-model",
            "--request-id",
            "ask-model-refusal",
        ])
        .output()
        .unwrap();
    assert!(!asked.status.success(), "{asked:?}");
    let observed = wait(
        &fixture,
        "human:requester",
        &["--request-id", "ask-model-refusal"],
    );
    assert!(observed.status.success(), "{asked:?}, {observed:?}");
    let end: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(end["end"]["reason"], "model_not_found", "{asked:?}");
    assert_eq!(end["end"]["class"], "failed");
    assert_eq!(end["end"]["project_seq"], 2);
    let unavailable = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "agent",
            "ask",
            "--run",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "still-not-a-model",
            "--request-id",
            "ask-build-unavailable",
            "--require-resource",
            "windows-build",
        ])
        .output()
        .unwrap();
    assert!(!unavailable.status.success(), "{unavailable:?}");
    let observed = wait(
        &fixture,
        "human:requester",
        &["--request-id", "ask-build-unavailable"],
    );
    assert!(observed.status.success(), "{unavailable:?}, {observed:?}");
    let end: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(
        end["end"]["reason"], "windows_grant_unavailable",
        "{unavailable:?}"
    );
    assert_eq!(end["end"]["class"], "blocked");
    assert_eq!(end["end"]["need"]["resource_or_decision"], "windows-build");
    assert_eq!(end["end"]["need"]["scope"], PROJECT);
    assert_eq!(end["end"]["project_seq"], 3);
    let queued = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "not-a-wake-model",
            "--request-id",
            "queued-model-refusal",
        ])
        .output()
        .unwrap();
    assert!(queued.status.success(), "{queued:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&queued.stdout).unwrap();
    let run = receipt["runId"].as_str().unwrap();
    let wake = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--run-id",
            run,
            "--once",
        ])
        .output()
        .unwrap();
    assert!(!wake.status.success(), "{wake:?}");
    let observed = wait(
        &fixture,
        "human:requester",
        &["--request-id", "queued-model-refusal"],
    );
    assert!(observed.status.success(), "{wake:?}, {observed:?}");
    let end: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(end["end"]["reason"], "model_not_found", "{wake:?}");
    assert_eq!(end["end"]["run_id"], run);
    assert_eq!(end["end"]["dispatch_id"], receipt["dispatchId"]);
    assert_eq!(end["end"]["project_seq"], 4);
}

fn activate_stall_zero_effects(fixture: &crate::harness::Prod) {
    let state = &fixture.state_inputs().state;
    let clock = &fixture.execution_inputs().clock;
    use wefton_service::orch_service::{
        ServiceOptions, activate_effect_authorization, default_lock_heartbeat_ms,
        default_lock_stale_ms, default_lock_timeout_ms, new_service,
    };
    let effects = new_service(
        state.clone(),
        fixture.state_inputs().folder_guard.clone(),
        ServiceOptions {
            data_dir: fixture.data_dir().to_path_buf(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        fixture.execution_inputs().process.clone(),
        clock.clone(),
    )
    .unwrap();
    activate_effect_authorization(&effects, "human:requester", Some("bubblewrap")).unwrap();
}

#[test]
fn stall_zero_spawn_reserves_before_model_preflight() {
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let args = [
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:requester",
        "--name",
        "new-worker",
        "--task-title",
        "Investigate report",
        "--task-text",
        "Check the catalog and return a report",
        "--runtime",
        "openai.codex",
        "--model",
        "not-a-spawn-model",
        "--request-id",
        "spawn-invalid-model",
    ];
    let attempt = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args(args)
        .output()
        .unwrap();
    assert!(!attempt.status.success(), "{attempt:?}");
    let first = wait(
        &fixture,
        "human:requester",
        &["--request-id", "spawn-invalid-model"],
    );
    assert!(first.status.success(), "spawn={attempt:?}; wait={first:?}");
    let end: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(end["end"]["reason"], "model_not_found", "{attempt:?}");
    assert_eq!(end["end"]["class"], "failed");
    assert_eq!(end["end"]["project_seq"], 1);
    assert!(end["end"]["message_id"].is_null());
    let again = wait(
        &fixture,
        "human:requester",
        &["--request-id", "spawn-invalid-model"],
    );
    assert_eq!(first.stdout, again.stdout);
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    assert_eq!(store.list("agents", &|_| true).unwrap().len(), 2);
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
}

#[test]
fn stall_zero_ask_request_ids_do_not_collide_between_requesters() {
    use wefton_contracts::stall_zero::DispatchSelector;
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::JsonValue;
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let mut scopes = Vec::new();
    for (actor, title) in [
        ("human:requester", "Check the first task"),
        ("human:other", "Check the second task"),
    ] {
        let JsonValue::Object(task) = fixture
            .handles()
            .create_task(
                PROJECT,
                actor,
                title,
                &["Return findings".into()],
                &[],
                Some(TARGET),
            )
            .unwrap()
        else {
            panic!("task record missing");
        };
        let JsonValue::String(task_id) = &task["id"] else {
            panic!("task ID missing");
        };
        let output = crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("WEFTON_DATA_DIR", fixture.data_dir())
            .args([
                "agent",
                "ask",
                "--project",
                PROJECT,
                "--actor",
                actor,
                "--agent",
                TARGET,
                "--from",
                SENDER,
                "--task",
                task_id,
                "--task-text",
                title,
                "--request-id",
                "same-caller-id",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{actor}: {output:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let dispatch = ledger
            .lookup(actor, &DispatchSelector::RequestId("same-caller-id".into()))
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.dispatch_id, receipt["dispatchId"]);
        assert_eq!(dispatch.run_id.as_deref(), receipt["runId"].as_str());
        assert_eq!(dispatch.task_id.as_deref(), Some(task_id.as_str()));
        scopes.push((dispatch.dispatch_id, dispatch.run_id, dispatch.message_id));
    }
    assert_ne!(scopes[0].0, scopes[1].0);
    assert_ne!(scopes[0].1, scopes[1].1);
    assert_ne!(scopes[0].2, scopes[1].2);
    assert_eq!(store.list("messages", &|_| true).unwrap().len(), 2);
}

#[test]
fn stall_zero_direct_session_uses_already_bound_dispatch() {
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::JsonValue;
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let JsonValue::Object(task) = fixture
        .handles()
        .create_task(
            PROJECT,
            "human:requester",
            "Check the originally bound model",
            &["Return findings".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task record missing");
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing");
    };
    let ask = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "not-the-substituted-catalog-model",
            "--request-id",
            "direct-session-adopts",
        ])
        .output()
        .unwrap();
    assert!(ask.status.success(), "{ask:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&ask.stdout).unwrap();
    let session = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", fixture.data_dir())
        .args([
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "human:requester",
            "--agent",
            TARGET,
            "--model",
            "gpt-5.6-sol",
            "--once",
        ])
        .output()
        .unwrap();
    assert!(!session.status.success(), "{session:?}");
    let observed = wait(
        &fixture,
        "human:requester",
        &["--request-id", "direct-session-adopts"],
    );
    let view: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(
        view["end"]["reason"], "model_not_found",
        "{session:?}, {observed:?}"
    );
    assert_eq!(view["end"]["dispatch_id"], receipt["dispatchId"]);
    assert_eq!(view["end"]["run_id"], receipt["runId"]);
    assert_eq!(view["end"]["project_seq"], 1);
}

#[test]
fn stall_zero_owner_feed_uses_project_open_not_leadership() {
    use wefton_feature_ports::projects::ProjectService;
    use wefton_foundation::core_error::JsonValue;
    let fixture = crate::harness::Prod::new();
    let project = fixture
        .handles()
        .open_project("owned-fixture", None, None, "human:opener")
        .unwrap();
    let state = &fixture.state_inputs().state;
    let project_store = state.project_store(&project.id).unwrap();
    let ledger = DispatchLedger::new(project_store, &project.id);
    ledger
        .append_event(
            ProjectEventV1 {
                event_id: "owner-escalation-fixture".into(),
                project_seq: 0,
                schema_version: SCHEMA_VERSION,
                project: project.id.clone(),
                observed_at: 100,
                kind: ProjectEventKind::OwnerEscalation,
                audience: EventAudienceV1 {
                    principals: vec![],
                    owner: true,
                },
                dispatch_id: None,
                result_id: None,
                prompt_ref: None,
            },
            &[],
        )
        .unwrap();
    let args = ["--for", "events", "--since", "e0"];
    for historical in [false, true] {
        if historical {
            state
                .store()
                .update("projects", &project.id, None, &mut |record| {
                    assert_eq!(
                        record.fields.remove("openedBy"),
                        Some(JsonValue::String("human:opener".into()))
                    );
                    Ok(Some(record.clone()))
                })
                .unwrap();
        }
        let feed = wait_in_project(&fixture, &project.id, "human:opener", &args);
        assert!(feed.status.success(), "{feed:?}");
        let value: serde_json::Value = serde_json::from_slice(&feed.stdout).unwrap();
        assert_eq!(value["events"].as_array().unwrap().len(), 1);
        assert_eq!(value["events"][0]["event_id"], "owner-escalation-fixture");
        assert_eq!(value["events"][0]["project_seq"], 1);
    }
    let other = wait_in_project(&fixture, &project.id, "human:owner", &args);
    let value: serde_json::Value = serde_json::from_slice(&other.stdout).unwrap();
    assert!(value["events"].as_array().unwrap().is_empty(), "{other:?}");
}

#[test]
fn stall_zero_resolved_binding_is_fenced_without_changing_request_intent() {
    use wefton_contracts::stall_zero::{
        DispatchOrigin, DispatchPhase, DispatchSelector, DispatchV1, ResolvedDispatchV1,
    };
    use wefton_foundation::core_error::ErrorCode;
    let fixture = crate::harness::Prod::new();
    fixture.seed_project(PROJECT);
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let reserved = DispatchV1 {
        project: PROJECT.into(),
        dispatch_id: "binding-probe".into(),
        request_id: "bind".into(),
        intent_digest: "intent-1".into(),
        requester: "human:user".into(),
        target: "unresolved-alias".into(),
        model: None,
        effort: None,
        task_id: None,
        message_id: None,
        run_id: None,
        parent_id: None,
        origin: DispatchOrigin::SpawnTask,
        grant_requirement: None,
        created_at: 100,
        admit_by: 1000,
        generation: 1,
        phase: DispatchPhase::Reserved,
    };
    ledger.reserve(reserved.clone(), vec![]).unwrap();
    let binding = ResolvedDispatchV1 {
        agent_id: "actual-agent".into(),
        model: Some("resolved-model".into()),
        effort: Some("high".into()),
        task_id: Some("spawned-task".into()),
        write: true,
    };
    assert_eq!(
        ledger
            .bind_resolved("binding-probe", 2, binding.clone(), "run-bound")
            .unwrap_err()
            .code,
        ErrorCode::StaleEpoch
    );
    let actual = ledger
        .bind_resolved("binding-probe", 1, binding.clone(), "run-bound")
        .unwrap();
    assert_eq!(actual.resolved, Some(binding.clone()));
    assert_eq!(
        ledger
            .bind_resolved("binding-probe", 1, binding.clone(), "run-bound")
            .unwrap(),
        actual
    );
    let mut change = binding;
    change.write = false;
    assert!(
        ledger
            .bind_resolved("binding-probe", 1, change, "run-bound")
            .is_err()
    );
    assert!(
        ledger
            .compare_and_swap(
                "binding-probe",
                1,
                &mut |row| {
                    row.resolved = None;
                    Ok(())
                },
                vec![]
            )
            .is_err()
    );
    let lookup = ledger
        .lookup("human:user", &DispatchSelector::RequestId("bind".into()))
        .unwrap()
        .unwrap();
    assert_eq!(lookup.target, "unresolved-alias");
    assert!(lookup.model.is_none() && lookup.task_id.is_none());
    assert_eq!(ledger.reserve(reserved.clone(), vec![]).unwrap(), lookup);
    let mut different = reserved;
    different.intent_digest = "different-intent".into();
    assert!(ledger.reserve(different, vec![]).is_err());
}

#[test]
fn stall_zero_installed_messages_queue_review_with_dispatch_and_run() {
    use wefton_contracts::proto_envelope::EnvelopeInput;
    use wefton_contracts::proto_vocab::MessageType;
    use wefton_contracts::stall_zero::{DispatchOrigin, DispatchSelector};
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::JsonValue;
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let input = EnvelopeInput {
        project_id: PROJECT.into(),
        from: SENDER.into(),
        to: TARGET.into(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), JsonValue::String("review_request".into())),
            ("text".into(), JsonValue::String("Review the result".into())),
        ]
        .into(),
        idempotency_key: "review-work".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    };
    let messages = fixture.handles();
    let caller = "human:review-assigner";
    let sent = messages.send_review_assignment(&input, caller).unwrap();
    let dispatch = ledger
        .lookup(
            caller,
            &DispatchSelector::RequestId("message:review-work".into()),
        )
        .unwrap()
        .expect("atomic review dispatch reservation");
    assert_eq!(dispatch.origin, DispatchOrigin::Review);
    assert_eq!(dispatch.requester, caller);
    assert_eq!(
        dispatch.message_id.as_deref(),
        Some(sent.message_id.as_str())
    );
    let run = store
        .get("runs", dispatch.run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        run.fields.get("requestMessageId"),
        Some(&JsonValue::String(sent.message_id.clone()))
    );
    assert_eq!(
        messages
            .send_review_assignment(&input, caller)
            .unwrap()
            .message_id,
        sent.message_id
    );
    assert_eq!(store.list("messages", &|_| true).unwrap().len(), 1);
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);

    assert!(
        store
            .delete("messages", &sent.message_id, None)
            .unwrap()
            .value
    );
    assert_eq!(
        messages
            .send_review_assignment(&input, caller)
            .unwrap()
            .message_id,
        sent.message_id
    );
    let source_message = sent.message_id.clone();
    ledger
        .compare_and_swap(
            &dispatch.dispatch_id,
            dispatch.generation,
            &mut |row| {
                row.dispatch.phase = wefton_contracts::stall_zero::DispatchPhase::Claimed;
                row.source = Some(wefton_contracts::stall_zero::TurnSourceV1::Message {
                    message_id: source_message.clone(),
                });
                Ok(())
            },
            vec![],
        )
        .unwrap();
    assert!(
        store
            .delete("messages", &sent.message_id, None)
            .unwrap()
            .value
    );
    assert!(messages.send_review_assignment(&input, caller).is_err());
    assert!(store.get("messages", &sent.message_id).unwrap().is_none());
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);

    let mut notice = input;
    notice.idempotency_key = "non-actionable-notice".into();
    notice
        .body
        .insert("kind".into(), JsonValue::String("owner_notice".into()));
    messages.send(&notice).unwrap();
    assert!(
        ledger
            .lookup(
                &format!("agent:{SENDER}"),
                &DispatchSelector::RequestId("message:non-actionable-notice".into()),
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn stall_zero_oneshot_live_text_precedes_process_exit() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wefton_contracts::turn_contract::{
        TurnDeadline, TurnEventKind, TurnRequest, default_turn_timeouts,
    };
    use wefton_execution_ports::transport::TransportPort;
    use wefton_foundation::core_error::JsonValue;
    use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};

    let temp = tempfile::tempdir().unwrap();
    let text = |v: &str| JsonValue::String(v.into());
    let script = r#"
printf '%s\n' '{"type":"heartbeat","data":"noise"}' '{"type":"text","data":"early evidence"}'
while [ ! -f proceed ]; do /bin/sleep .01; done
printf '%s\n' '{"type":"end"}'
"#;
    let manifest = JsonValue::Object(
        [
            ("driver".into(), text("structured-cli")),
            ("executable".into(), text("/bin/sh")),
            (
                "args".into(),
                JsonValue::Array(vec![text("-c"), text(script)]),
            ),
            (
                "output".into(),
                JsonValue::Object(
                    [
                        ("format".into(), text("events")),
                        ("event_type_field".into(), text("type")),
                        ("result_event".into(), text("end")),
                        ("text_event".into(), text("text")),
                        ("content_field".into(), text("data")),
                        ("error_event".into(), text("error")),
                        ("append_text_deltas".into(), JsonValue::Bool(true)),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    );
    let transport = open_one_shot_transport(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        Default::default(),
        manifest,
        OneShotSessionOptions {
            cwd: temp.path().into(),
            model: None,
            effort: None,
            options: Default::default(),
            placeholders: Default::default(),
            instructions: None,
            recap: None,
            write: false,
            conversation: false,
            resume: None,
        },
    )
    .unwrap()
    .with_item_observation_for_tests(true);
    let request = TurnRequest {
        effort: None,
        project_id: PROJECT.into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "owned-probe".into(),
        runtime_session_id: "peer-session".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "ignored".into(),
        prompt_member_ids: vec!["message".into()],
        timeouts: default_turn_timeouts(),
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "one-shot-activity-test".into(),
    };
    let mut verified = Vec::new();
    let result = transport
        .send_turn(&request, &mut |event| match event.event {
            TurnEventKind::Text { text } => {
                verified.push(text);
                std::fs::write(temp.path().join("proceed"), []).unwrap();
            }
            TurnEventKind::ToolStart { .. } | TurnEventKind::ToolEnd { .. } => {
                panic!("opaque tools must not produce lifecycle evidence")
            }
            _ => {}
        })
        .unwrap();
    assert_eq!(
        verified,
        ["early evidence"],
        "verified output must release the live peer: {result:?}"
    );
    assert!(result.ok, "{result:?}");
}

#[test]
fn stall_zero_controller_refusal_is_a_durable_blocked_end() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    use std::time::{Duration, Instant};
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::JsonValue;

    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const REQUESTER: &str = "human:requester";
    let fixture = crate::harness::Prod::new_with_stall_rpc();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let JsonValue::Object(task) = fixture
        .handles()
        .create_task(
            PROJECT,
            REQUESTER,
            "Check grant",
            &["Use the approved build lane".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task missing")
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing")
    };
    let root = fixture.data_dir().canonicalize().unwrap();
    let private = root.join("grant-peer");
    std::fs::create_dir(&private).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = private.join("controller.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = root.join("windows-build-controller.json");
    std::fs::write(
        &config,
        serde_json::json!({
            "socket": socket,
            "uid": rustix::process::geteuid().as_raw(),
            "seat":"fixture-seat", "build_class":"test", "authority":"fixture-controller"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();

    let peer = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut frame = String::new();
                    BufReader::new(&stream).read_line(&mut frame).unwrap();
                    let mut request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                    assert_eq!(request["op"], "request");
                    assert_eq!(request["scope"]["project"], PROJECT);
                    assert_eq!(request["scope"]["seat"], "fixture-seat");
                    request["decision"] = "denied".into();
                    writeln!(stream, "{request}").unwrap();
                    return true;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => return false,
            }
        }
    });
    let request = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", &root)
        .args([
            "agent",
            "ask",
            "--run",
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
            "--model",
            "gpt-5.6-sol",
            "--request-id",
            "grant-denial",
            "--require-resource",
            "windows-build",
        ])
        .output()
        .unwrap();
    let observed = wait(&fixture, REQUESTER, &["--request-id", "grant-denial"]);
    assert!(!request.status.success(), "{request:?}");
    let error_text = String::from_utf8_lossy(&request.stderr);
    assert!(
        error_text.contains("Turn context is unavailable"),
        "{error_text}"
    );
    assert!(error_text.contains("回合情境無法使用"), "{error_text}");
    assert!(
        error_text.contains("windows_grant_unavailable"),
        "{error_text}"
    );
    assert!(observed.status.success(), "{observed:?}");
    let end: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(
        end["end"]["reason"], "windows_grant_unavailable",
        "{request:?}"
    );
    assert_eq!(end["end"]["class"], "blocked");
    assert_eq!(
        end["end"]["need"]["authority"],
        "host build grant controller"
    );
    assert_eq!(end["end"]["need"]["scope"], PROJECT);
    assert!(
        !peer.join().unwrap(),
        "unprotected controller must never be contacted"
    );
}

mod grant;

mod legacy;
