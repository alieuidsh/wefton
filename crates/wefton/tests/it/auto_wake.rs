#![cfg(target_os = "linux")]

use super::auto_wake_fixture as fixture;

use fixture::{
    PROJECT, RUNTIME, insert_agent, insert_message, install, live, message_delivery, run_once,
    runner_request, runner_service, running_row_seen, settled_reply, shared, waiting_reason,
    wake_config,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;

fn body_text(value: &str) -> BTreeMap<String, JsonValue> {
    [("text".to_string(), JsonValue::String(value.into()))]
        .into_iter()
        .collect()
}

fn state_of(install: &fixture::Install) -> Arc<dyn wefton_state_ports::store::StatePorts> {
    install.set.state_inputs().unwrap().state.clone()
}

#[test]
fn status_shows_expired_login_before_the_waiting_task_is_dispatched() {
    use wefton_sign_in::login_health::{
        CliProbe, HealthNotifier, HealthReading, HealthStore, PortCliProbe, ProbeOutcome,
        check_health,
    };
    struct Memory(Option<HealthReading>);
    impl HealthStore for Memory {
        fn get(&self, _: &str) -> Option<HealthReading> {
            self.0.clone()
        }
        fn put(&mut self, _: &str, reading: HealthReading) {
            self.0 = Some(reading);
        }
    }
    struct Notices;
    impl HealthNotifier for Notices {
        fn notify(&mut self, _: &str, _: &str) {}
    }
    let install = install();
    let store = install.project_store();
    let first = "agent_10000000000000000000000000000001";
    insert_agent(store, &install.repo, first, "worker", &[]);
    insert_message(
        store,
        "msg_10000000000000000000000000000001",
        "human:test",
        first,
        "TASK_ASSIGN",
        body_text("earlier task"),
        1,
        None,
    );
    let agent = "agent_20000000000000000000000000000002";
    insert_agent(
        store,
        &install.repo,
        agent,
        "worker",
        &[("runtimePluginId", JsonValue::String("meta.muse".into()))],
    );
    insert_message(
        store,
        "msg_20000000000000000000000000000002",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("unchanged task"),
        2,
        None,
    );
    let script = install.root.join("expired-runtime");
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\nprintf 'not logged in\\n'\nexit 1\n",
        0o700,
    )
    .unwrap();
    let execution = install.set.execution_inputs().unwrap();
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let clock = execution.clock.clone();
    let root = install.root.clone();
    let holds: Arc<wefton_agents::runner_svc::RunnerHolds> = Arc::new(move |_| {
        let cli = CliProbe {
            codex: script.clone(),
            muse: script.clone(),
            grok: script.clone(),
            timeout: Duration::from_secs(1),
        };
        let probe = PortCliProbe {
            cli: &cli,
            presence: wefton_sign_in::login_health::LoginPresence::default(),
            process: process.as_ref(),
            clock: clock.as_ref(),
            request: wefton_execution_ports::process::ProcessSpawnRequest {
                command: String::new(),
                argv: vec![],
                cwd: root.clone(),
                environment: Default::default(),
                controls: Default::default(),
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: "health-test".into(),
                    phase: "health".into(),
                    remaining_ms: 1000,
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            },
        };
        let reading = check_health(
            &probe,
            &mut Memory(None),
            &mut Notices,
            "meta.muse",
            clock.as_ref(),
            Duration::ZERO,
            true,
        )
        .unwrap();
        assert_eq!(reading.outcome, ProbeOutcome::NotLoggedIn);
        Ok(if reading.outcome == ProbeOutcome::NotLoggedIn {
            vec![wefton_agents::runner_svc::RunnerHold {
                pool: "meta.muse".into(),
                quota_group: "default".into(),
                class: "auth".into(),
                next_eligible: None,
                agent: None,
                note: None,
            }]
        } else {
            vec![]
        })
    });
    let service = runner_service(&install, wake_config(&install, 1, 1), Some(holds));
    let status = wefton_agents::runner_svc::runner_status(&service, PROJECT, "human:test").unwrap();
    assert!(
        status.waiting.iter().any(|row| row.agent_id == agent
            && row
                .error
                .as_deref()
                .is_some_and(|text| text.contains("wefton login muse"))),
        "{:?}",
        status.waiting
    );
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    run_once(&service).unwrap();
    assert_eq!(
        message_delivery(store, "msg_20000000000000000000000000000002"),
        "QUEUED"
    );
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_idle_leader_runs_a_typed_wake_without_a_message() {
    use wefton_contracts::stall_zero::*;
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::stall_zero::{DispatchLedger, WAKE_OBLIGATIONS, read, wake_prompt_key};
    use wefton_state_ports::store::InsertRecord;

    let install = install();
    let store = install.project_store();
    let leader = "agent_10000000000000000000000000000001";
    insert_agent(store, &install.repo, leader, "leader", &[]);
    let principal = format!("agent:{leader}");
    store
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("leaderId".into(), JsonValue::String(leader.into())),
                    (
                        "expiresAt".into(),
                        JsonValue::String("2099-01-01T00:00:00.000Z".into()),
                    ),
                    ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ]
                .into(),
            },
        )
        .unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let event_id = "stall:dispatch-stuck:1:start";
    let now: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap();
    let event = ProjectEventV1 {
        event_id: event_id.into(),
        project_seq: 0,
        schema_version: SCHEMA_VERSION,
        project: PROJECT.into(),
        observed_at: now,
        kind: ProjectEventKind::Stall,
        audience: EventAudienceV1 {
            principals: vec![principal.clone()],
            owner: false,
        },
        dispatch_id: Some("dispatch-stuck".into()),
        result_id: None,
        prompt_ref: Some(event_id.into()),
    };
    let wake = WakeObligationV1 {
        project: PROJECT.into(),
        event_id: event_id.into(),
        dispatch_id: "dispatch-stuck".into(),
        leader: principal,
        prompt_ref: event_id.into(),
        deadline: now + ADMISSION_MAX_MS,
        state: WakeState::Pending,
    };
    ledger
        .append_event(
            event,
            &[wefton_state_ports::stall_zero::insert(WAKE_OBLIGATIONS, event_id, &wake).unwrap()],
        )
        .unwrap();
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).unwrap();
    let det = ledger
        .end(&format!("wake:{event_id}"))
        .unwrap()
        .expect("leader wake end");
    assert_eq!(det.evidence.class, EndClass::Done, "{:?}", det.evidence);
    assert_eq!(det.message_id, None);
    assert_eq!(
        shared().sent_messages.lock().unwrap().as_slice(),
        [wake_prompt_key(event_id)]
    );
    let wake: WakeObligationV1 = read(store, WAKE_OBLIGATIONS, event_id).unwrap().unwrap();
    assert_eq!(wake.state, WakeState::Settled);
    let head = ledger.event_head().unwrap();
    run_once(&service).unwrap();
    assert_eq!(ledger.event_head().unwrap(), head);
}

#[test]
fn real_iso_c1_task_assign_starts_turn_and_settles() {
    let install = install();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000001",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    let state = state_of(&install);
    std::thread::scope(|scope| {
        let seen = scope.spawn(move || running_row_seen(state, Duration::from_secs(30)));
        wefton_agents::runner_svc::run_runner_once(&service, &runner_request())
            .expect("round runs");
        assert!(
            seen.join().unwrap(),
            "runner-running row present during the run"
        );
    });
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        shared().sent_agents.lock().unwrap().as_slice(),
        ["agent_10000000000000000000000000000001"]
    );
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000001"),
        "ACKNOWLEDGED"
    );
    assert!(
        settled_reply(store, "msg_00000000000000000000000000000001"),
        "settled reply recorded"
    );
    let left = store.list("runner-running", &|_| true).unwrap();
    assert!(left.is_empty(), "row removed after exit: {left:?}");
}

#[test]
fn real_iso_c2_two_agents_start_third_waits_on_cap() {
    let install = install();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_20000000000000000000000000000002",
        "reviewer",
        &[],
    );
    insert_agent(
        store,
        &install.repo,
        "agent_30000000000000000000000000000003",
        "engineer",
        &[],
    );
    insert_agent(
        store,
        &install.repo,
        "agent_40000000000000000000000000000004",
        "worker",
        &[],
    );
    // Review requests come from the leader (never a human): the verdict
    // correction is sent from the requester, who must be on the roster.
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "leader",
        &[],
    );
    let mut review_body = BTreeMap::new();
    review_body.insert("kind".into(), JsonValue::String("review_request".into()));
    review_body.insert("text".into(), JsonValue::String("please review".into()));
    review_body.insert("taskId".into(), JsonValue::String("task-1".into()));
    review_body.insert(
        "reportRevision".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000011",
        "agent_10000000000000000000000000000001",
        "agent_20000000000000000000000000000002",
        "REVIEW_REQUEST",
        review_body,
        1,
        Some("task-1"),
    );
    let review_copy = fixture::stage_review_copy(
        &install,
        "agent_20000000000000000000000000000002",
        "task-1",
        1,
    );
    super::wake_review_delivery::queued(
        store,
        PROJECT,
        "agent_20000000000000000000000000000002",
        "msg_00000000000000000000000000000011",
        Some(review_copy),
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000012",
        "human:test",
        "agent_30000000000000000000000000000003",
        "QUESTION",
        body_text("rework this"),
        2,
        None,
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000013",
        "human:test",
        "agent_40000000000000000000000000000004",
        "TASK_ASSIGN",
        body_text("later"),
        3,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 2, 20), None);
    run_once(&service).expect("round runs");
    let sent = shared().sent_agents.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "both turns started in one round: {sent:?}");
    assert!(
        sent.contains(&"agent_20000000000000000000000000000002".to_string()),
        "{sent:?}"
    );
    assert!(
        sent.contains(&"agent_30000000000000000000000000000003".to_string()),
        "{sent:?}"
    );
    let (reason, _) =
        waiting_reason(store, "agent_40000000000000000000000000000004").expect("third agent waits");
    assert_eq!(reason, "limit_global");
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000013"),
        "QUEUED"
    );
}

#[test]
fn c3_notices_and_heartbeat_stay_queued() {
    let install = install();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    let mut notice = BTreeMap::new();
    notice.insert("kind".into(), JsonValue::String("report_held".into()));
    notice.insert("text".into(), JsonValue::String("held".into()));
    insert_message(
        store,
        "msg_00000000000000000000000000000021",
        "agent:other",
        "agent_10000000000000000000000000000001",
        "INFO",
        notice,
        1,
        None,
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000022",
        "agent:other",
        "agent_10000000000000000000000000000001",
        "HEARTBEAT",
        body_text("beat"),
        2,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("round runs");
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000021"),
        "QUEUED"
    );
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000022"),
        "QUEUED"
    );
}

#[test]
fn c4_busy_agent_skipped_with_reason() {
    let install = install();
    let store = install.project_store();
    let mut turn = BTreeMap::new();
    turn.insert(
        "messageId".into(),
        JsonValue::String("msg_90000000000000000000000000000009".into()),
    );
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[("currentTurn", JsonValue::Object(turn))],
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000031",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("round runs");
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    let (reason, _) =
        waiting_reason(store, "agent_10000000000000000000000000000001").expect("busy agent waits");
    assert_eq!(reason, "agent_busy");
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000031"),
        "QUEUED"
    );
}

#[test]
fn c5_quota_hold_blocks_with_named_reason() {
    let install = install();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000041",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    let holds = Arc::new(move |_: std::time::SystemTime| {
        Ok(vec![wefton_agents::runner_svc::RunnerHold {
            pool: RUNTIME.into(),
            quota_group: "default".into(),
            class: "quota".into(),
            next_eligible: None,
            agent: None,
            note: None,
        }])
    });
    let service = runner_service(&install, wake_config(&install, 8, 20), Some(holds));
    run_once(&service).expect("round runs");
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    let (reason, error) =
        waiting_reason(store, "agent_10000000000000000000000000000001").expect("held agent waits");
    assert_eq!(reason, "quota_exhausted");
    assert!(
        error.unwrap_or_default().contains(RUNTIME),
        "waiting reason names the hold"
    );
}

#[test]
fn real_iso_c7_daemon_starts_turn_then_stops_clean() {
    use wefton_agents::runner_svc::{start_runner, stop_runner};
    let install = install();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("first round runs");
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    insert_message(
        store,
        "msg_00000000000000000000000000000051",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    run_once(&service).expect("second round runs");
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000051"),
        "ACKNOWLEDGED"
    );
    assert!(
        settled_reply(store, "msg_00000000000000000000000000000051"),
        "settled reply recorded"
    );
    let mut daemon_request = runner_request();
    daemon_request.once = false;
    let record = start_runner(&service, &daemon_request).expect("daemon starts");
    assert_eq!(record.status, "running");
    // The fake spawn returns a process ID without running the executable.
    // Model its claim now that the foreground rounds have released ownership.
    use wefton_foundation::core_error::JsonNumber;
    let began = record
        .process_started_at
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    store
        .update("runner-control", PROJECT, None, &mut |row| {
            row.fields.insert(
                "holder_pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(record.pid))),
            );
            row.fields.insert(
                "holder_started_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    u64::try_from(began.as_millis()).unwrap(),
                )),
            );
            Ok(None)
        })
        .unwrap();
    let receipt =
        stop_runner(&service, PROJECT, "human:test", Duration::from_secs(2)).expect("daemon stops");
    assert!(receipt.stopped, "stop receipt: {receipt:?}");
    assert!(
        live().live_pids().is_empty(),
        "no child process left behind"
    );
}

#[test]
fn twice_failed_message_is_marked_and_blocked() {
    let install = fixture::install_recording_clock();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000071",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    live().fail_agent("agent_10000000000000000000000000000001");
    if !cfg!(feature = "stall-zero-b") {
        // Each turn takes the message before its process fails.
        live().take_before_failing(install.set.state_inputs().unwrap().state.clone());
    }
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("first round runs");
    if cfg!(feature = "stall-zero-b") {
        let id = "msg_00000000000000000000000000000071";
        assert_eq!(message_delivery(store, id), "FAILED");
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(store, PROJECT);
        let end = ledger.end(&format!("legacy:{id}")).unwrap().unwrap();
        assert_eq!(end.requester, "human:test");
        assert_eq!(
            end.evidence.class,
            wefton_contracts::stall_zero::EndClass::Failed
        );
        assert_eq!(end.evidence.reason, "wake_child_failed");
        let head = ledger.event_head().unwrap();
        run_once(&service).expect("second round runs");
        assert_eq!(ledger.event_head().unwrap(), head);
        assert_eq!(live().spawn_calls().len(), 1);
        return;
    }
    fixture::exhaust_retries(&install, &service, "agent_10000000000000000000000000000001");
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000071"),
        "FAILED"
    );
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&JsonValue::String("BLOCKER".into()))
                && row.fields.get("to") == Some(&JsonValue::String("human:test".into()))
        })
        .unwrap();
    assert_eq!(blockers.len(), 1, "one BLOCKER to the sender");
    // RU3: the child's own error line reaches the sender, not only "failed twice".
    let blocker_text = match blockers[0].fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    assert!(
        blocker_text.contains("forced wake failure / 強制喚醒失敗"),
        "{blocker_text}"
    );
    let (reason, error) = waiting_reason(store, "agent_10000000000000000000000000000001")
        .expect("failure is visible");
    assert_eq!(reason, "message_failed");
    assert!(
        error.unwrap_or_default().contains("forced wake failure"),
        "waiting row names the child's error"
    );
}

/// A launch that the project itself stops is refused for good: FAILED at once, one BLOCKER to
/// the sender and one to the leader, each with the way out and a command that reader may give;
/// no later round tries again.
#[test]
fn a_launch_that_the_project_stops_is_told_once_and_not_tried_again() {
    use wefton_contracts::project_autorun::{REFUSED_LINK, refusal_text};
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = install();
    let store = install.project_store();
    let agent = "agent_10000000000000000000000000000001";
    let leader = "agent_10000000000000000000000000000009";
    let message = "msg_00000000000000000000000000000074";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_agent(store, &install.repo, leader, "leader", &[]);
    store
        .insert(
            wefton_state_ports::leader_inbox::LEADER_RECORD,
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".to_owned(), JsonValue::String(leader.into()))].into(),
            },
        )
        .unwrap();
    insert_message(
        store,
        message,
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    let request = wefton_contracts::request::Row {
        id: message.into(),
        project_id: PROJECT.into(),
        agent_id: agent.into(),
        ..Default::default()
    };
    store
        .insert(
            wefton_contracts::request::COLLECTION,
            &wefton_feature_ports::request::encode(&request).unwrap(),
        )
        .unwrap();
    let text = refusal_text(REFUSED_LINK, Some(".github"), Some("/seat")).unwrap();
    live().fail_agent_with(
        agent,
        format!(
            "error: {text} (reason=retained_spawn_refused machine_code={REFUSED_LINK} path=.github)\n"
        ),
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    for _ in 0..3 {
        run_once(&service).expect("round runs");
    }
    assert_eq!(message_delivery(store, message), "FAILED");
    assert_eq!(live().spawn_calls().len(), 1, "one try");
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&JsonValue::String("BLOCKER".into()))
        })
        .unwrap();
    assert_eq!(blockers.len(), 2, "{blockers:?}");
    for (to, actor) in [
        ("human:test", "human:test".to_owned()),
        (leader, format!("agent:{leader}")),
    ] {
        let row = blockers
            .iter()
            .find(|row| row.fields.get("to") == Some(&JsonValue::String(to.into())))
            .expect(to);
        let said = format!("{:?}", row.fields);
        for part in [
            "open that folder as the project",
            "上層資料夾",
            "is not tried again by itself",
            &format!("wefton message retry {message} --actor {actor}"),
        ] {
            assert!(said.contains(part), "{to}: {part}: {said}");
        }
    }
}

#[test]
fn runner_shows_current_limit_after_an_earlier_spawn_failure() {
    for global_limit in [false, true] {
        let install = install();
        let store = install.project_store();
        let agent = "agent_10000000000000000000000000000001";
        let message = "msg_00000000000000000000000000000074";
        insert_agent(store, &install.repo, agent, "worker", &[]);
        insert_message(
            store,
            message,
            "human:test",
            agent,
            "TASK_ASSIGN",
            body_text("do the thing"),
            1,
            None,
        );
        live().fail_agent(agent);
        let first = runner_service(&install, wake_config(&install, 8, 20), None);
        run_once(&first).expect("the refused turn is recorded");
        let (reason, error) = waiting_reason(store, agent).expect("failure is visible");
        assert_eq!(reason, "spawn_failed");
        assert!(error.unwrap_or_default().contains("forced wake failure"));

        if global_limit {
            let other = "agent_20000000000000000000000000000002";
            insert_agent(store, &install.repo, other, "worker", &[]);
            insert_message(
                store,
                "msg_00000000000000000000000000000075",
                "human:test",
                other,
                "TASK_ASSIGN",
                body_text("other work"),
                2,
                None,
            );
        }
        let config = if global_limit {
            wake_config(&install, 1, 20)
        } else {
            wake_config(&install, 8, 0)
        };
        let limited = runner_service(&install, config, None);
        run_once(&limited).expect("the next round is limited");
        let (reason, error) = waiting_reason(store, agent).expect("current wait is visible");
        assert_eq!(
            reason,
            if global_limit {
                "limit_global"
            } else {
                "next_round"
            }
        );
        let error = error.unwrap_or_default();
        assert!(
            error.contains(if global_limit {
                "maxConcurrent"
            } else {
                "maxStartsPerRound"
            }),
            "{error}"
        );
        if global_limit {
            assert!(
                error.contains("Limit of 1") && error.contains("automatically"),
                "{error}"
            );
            assert!(
                error.contains("settings set runner.maxConcurrent 2") && error.contains(PROJECT),
                "{error}"
            );
        }
        assert!(!error.contains("forced wake failure"), "{error}");
        assert_eq!(message_delivery(store, message), "QUEUED");
    }
}

/// A wake whose child exits before it takes the message was refused before
/// any turn was sent: it never counts toward FAILED, sends no BLOCKER, and the
/// agent's waiting row carries the child's error.
#[test]
fn refused_wakes_never_fail_the_message() {
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = install();
    let store = install.project_store();
    let agent = "agent_10000000000000000000000000000001";
    let message = "msg_00000000000000000000000000000073";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        message,
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    live().fail_agent(agent);
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    for _ in 0..3 {
        run_once(&service).expect("round runs");
    }
    assert_eq!(message_delivery(store, message), "QUEUED");
    assert!(
        store
            .get("runner-wake-failures", message)
            .unwrap()
            .is_none()
    );
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&JsonValue::String("BLOCKER".into()))
        })
        .unwrap();
    assert!(blockers.is_empty(), "a refused wake sent a BLOCKER");
    let (reason, error) = waiting_reason(store, agent).expect("the refusal is visible");
    assert_eq!(reason, "spawn_failed");
    assert!(
        error.unwrap_or_default().contains("forced wake failure"),
        "waiting row names the child's error"
    );
}

/// Agents whose wakes are refused before any turn never take every round's
/// only slot: a later message to another agent still runs, even when two
/// agents that cannot start hold older messages.
#[test]
fn an_agent_that_cannot_start_never_starves_another() {
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = install();
    let store = install.project_store();
    let stuck = "agent_10000000000000000000000000000001";
    let other = "agent_10000000000000000000000000000002";
    let stuck_too = "agent_10000000000000000000000000000003";
    insert_agent(store, &install.repo, stuck, "worker", &[]);
    insert_agent(store, &install.repo, other, "worker", &[]);
    insert_agent(store, &install.repo, stuck_too, "worker", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000076",
        "human:test",
        stuck_too,
        "TASK_ASSIGN",
        body_text("more older work"),
        1,
        None,
    );
    live().fail_agent(stuck_too);
    insert_message(
        store,
        "msg_00000000000000000000000000000074",
        "human:test",
        stuck,
        "TASK_ASSIGN",
        body_text("the older work"),
        1,
        None,
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000075",
        "human:test",
        other,
        "TASK_ASSIGN",
        body_text("the newer work"),
        2,
        None,
    );
    live().fail_agent(stuck);
    let service = runner_service(&install, wake_config(&install, 1, 20), None);
    for _ in 0..4 {
        run_once(&service).expect("round runs");
    }
    assert!(
        live().spawn_calls().iter().any(|call| call.agent == other),
        "the other agent never got the slot: {:?}",
        live().spawn_calls()
    );
}

#[test]
fn real_iso_recovered_agent_runs_amid_continuous_successful_arrivals() {
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = fixture::install_recording_clock();
    let store = install.project_store();
    let recovering = "agent_10000000000000000000000000000004";
    let busy = "agent_10000000000000000000000000000005";
    let oldest = "msg_00000000000000000000000000000077";
    for agent in [recovering, busy] {
        insert_agent(store, &install.repo, agent, "worker", &[]);
    }
    let queue = |id: &str, agent: &str, seq| {
        insert_message(
            store,
            id,
            "human:test",
            agent,
            "TASK_ASSIGN",
            body_text("new work"),
            seq,
            None,
        )
    };
    let round = || {
        let service = runner_service(&install, wake_config(&install, 1, 1), None);
        run_once(&service).expect("round runs");
    };
    live().fail_agent(recovering);
    queue(oldest, recovering, 1);
    round();
    assert!(waiting_reason(store, recovering).is_some());
    let mut arrivals = Vec::new();
    for seq in 2..=6 {
        if seq == 3 {
            live().recover_agent(recovering);
            install.set.execution_inputs().unwrap().clock.sleep(10_000);
        }
        let id = format!("msg_{seq:032}");
        queue(&id, busy, seq);
        arrivals.push(id);
        round();
        if seq >= 4 {
            assert_eq!(message_delivery(store, oldest), "ACKNOWLEDGED");
        }
    }
    assert!(settled_reply(store, oldest));
    assert!(
        arrivals
            .iter()
            .filter(|id| settled_reply(store, id))
            .count()
            >= 2
    );
}

/// Refused agents take the only slot in turn, so one whose cause is gone runs.
#[test]
fn real_iso_refused_agents_take_the_only_slot_in_turn() {
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = fixture::install_recording_clock();
    let store = install.project_store();
    let agents = [
        "agent_10000000000000000000000000000004",
        "agent_10000000000000000000000000000005",
        "agent_10000000000000000000000000000006",
    ];
    let messages = [
        "msg_00000000000000000000000000000077",
        "msg_00000000000000000000000000000078",
        "msg_00000000000000000000000000000079",
    ];
    for (seq, (agent, message)) in (1u64..).zip(agents.iter().zip(messages)) {
        insert_agent(store, &install.repo, agent, "worker", &[]);
        insert_message(
            store,
            message,
            "human:test",
            agent,
            "TASK_ASSIGN",
            body_text("work"),
            seq,
            None,
        );
        live().fail_agent(agent);
    }
    let service = runner_service(&install, wake_config(&install, 1, 20), None);
    for _ in 0..3 {
        run_once(&service).expect("round runs");
    }
    for agent in agents {
        assert!(
            waiting_reason(store, agent).is_some(),
            "{agent} was never tried"
        );
    }
    live().recover_agent(agents[2]);
    install.set.execution_inputs().unwrap().clock.sleep(10_000);
    for _ in 0..3 {
        run_once(&service).expect("round runs");
    }
    assert_ne!(
        message_delivery(store, messages[2]),
        "QUEUED",
        "the recovered agent never got the slot: {:?}",
        live().spawn_calls()
    );
}

#[test]
fn only_roles_with_a_write_grant_are_woken_with_write_access() {
    if cfg!(feature = "stall-zero-b") {
        return;
    }
    let install = install();
    let store = install.project_store();
    let worker = "agent_10000000000000000000000000000007";
    let leader = "agent_10000000000000000000000000000008";
    let researcher = "agent_10000000000000000000000000000009";
    let cases = [
        (
            worker,
            "worker",
            "TASK_ASSIGN",
            "msg_00000000000000000000000000000080",
        ),
        (
            leader,
            "leader",
            "BLOCKER",
            "msg_00000000000000000000000000000081",
        ),
        (
            researcher,
            "researcher",
            "TASK_ASSIGN",
            "msg_00000000000000000000000000000082",
        ),
    ];
    for (seq, (agent, role, kind, message)) in (1u64..).zip(cases) {
        insert_agent(store, &install.repo, agent, role, &[]);
        insert_message(
            store,
            message,
            "human:test",
            agent,
            kind,
            body_text("work"),
            seq,
            None,
        );
        live().fail_agent(agent);
    }
    let service = runner_service(&install, wake_config(&install, 2, 20), None);
    run_once(&service).expect("round runs");
    let calls = live().spawn_calls();
    let write_of = |agent: &str| {
        calls
            .iter()
            .find(|call| call.agent == agent)
            .map(|call| call.write)
    };
    assert_eq!(write_of(worker), Some(true), "{calls:?}");
    assert_eq!(write_of(leader), None, "{calls:?}");
    assert_eq!(write_of(researcher), Some(false), "{calls:?}");
}

/// A child `error:` line carrying credential-shaped values
/// must never reach the BLOCKER text or the stored waiting record; the
/// non-secret part of the reason still reaches both.
#[test]
fn ru3_child_error_secrets_never_reach_blocker_or_waiting() {
    // Assembled at runtime so this source never holds a credential-shaped
    // literal; prefix and payload meet in format!.
    let pat_prefix = ["gh", "p_"].concat();
    let pat_payload: String = "A".repeat(24);
    let bearer_payload = "abcdef1234567890";
    let secret_line = format!(
        "error: deploy failed marker-keep-secret-7 {}{} Bearer {} api_key=super-secret-value\n",
        pat_prefix, pat_payload, bearer_payload
    );
    let full_pat = format!("{pat_prefix}{pat_payload}");
    let install = fixture::install_recording_clock();
    let store = install.project_store();
    insert_agent(
        store,
        &install.repo,
        "agent_10000000000000000000000000000001",
        "worker",
        &[],
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000072",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    live().fail_agent_with("agent_10000000000000000000000000000001", secret_line);
    // Each turn takes the message before its process fails.
    live().take_before_failing(install.set.state_inputs().unwrap().state.clone());
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("first round runs");
    fixture::exhaust_retries(&install, &service, "agent_10000000000000000000000000000001");
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000072"),
        "FAILED"
    );
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&JsonValue::String("BLOCKER".into()))
                && row.fields.get("to") == Some(&JsonValue::String("human:test".into()))
        })
        .unwrap();
    assert_eq!(blockers.len(), 1, "one BLOCKER to the sender");
    let blocker_text = match blockers[0].fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let (reason, error) = waiting_reason(store, "agent_10000000000000000000000000000001")
        .expect("failure is visible");
    assert_eq!(reason, "message_failed");
    let waiting_error = error.unwrap_or_default();
    for secret in [full_pat.as_str(), bearer_payload, "super-secret-value"] {
        assert!(
            !blocker_text.contains(secret),
            "BLOCKER leaks the child secret: {blocker_text}"
        );
        assert!(
            !waiting_error.contains(secret),
            "waiting record leaks the child secret: {waiting_error}"
        );
    }
    for kept in ["marker-keep-secret-7", "deploy failed"] {
        assert!(
            blocker_text.contains(kept),
            "BLOCKER keeps the non-secret reason: {blocker_text}"
        );
        assert!(
            waiting_error.contains(kept),
            "waiting record keeps the non-secret reason: {waiting_error}"
        );
    }
}

/// RU3: a reviewer seat is spawned with a seat brief (its oldest message) and
/// is later sent a review request. The runner must start the turn for the
/// review request; the seat brief can never be bound to a review.
#[test]
fn real_iso_ru3_reviewer_seat_wake_binds_the_review_request_not_the_seat_brief() {
    let install = install();
    let store = install.project_store();
    let reviewer = "agent_10000000000000000000000000000009";
    insert_agent(store, &install.repo, reviewer, "reviewer", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000091",
        "human:test",
        reviewer,
        "TASK_ASSIGN",
        body_text("Reviewer seat. Wait for a review assignment."),
        1,
        None,
    );
    let mut request_body = body_text("review this");
    request_body.insert("kind".into(), JsonValue::String("review_request".into()));
    insert_message(
        store,
        "msg_00000000000000000000000000000092",
        "human:test",
        reviewer,
        "QUESTION",
        request_body,
        2,
        None,
    );
    let copy = fixture::stage_review_copy(&install, reviewer, "task-1", 1);
    super::wake_review_delivery::queued(
        store,
        PROJECT,
        reviewer,
        "msg_00000000000000000000000000000092",
        Some(copy),
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    run_once(&service).expect("round runs");
    assert!(
        shared()
            .sent_agents
            .lock()
            .unwrap()
            .iter()
            .any(|id| id == reviewer)
    );
    let bound: Vec<_> = store
        .list("runs", &|row| {
            row.fields.get("agentId") == Some(&JsonValue::String(reviewer.into()))
        })
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.fields.get("requestMessageId") {
            Some(JsonValue::String(id)) => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        bound,
        ["msg_00000000000000000000000000000092"],
        "the wake run is bound to the review request"
    );
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000091"),
        "QUEUED",
        "the seat brief is never started as a turn"
    );
}

#[path = "auto_wake_native.rs"]
mod native;
