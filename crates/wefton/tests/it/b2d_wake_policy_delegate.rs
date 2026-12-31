#![cfg(target_os = "linux")]

use std::time::{Duration, SystemTime};

use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::StatePorts;

use super::auto_wake_fixture as awake;

const M: &str = "agent_d2d00000000000000000000000000001";
const X: &str = "agent_d2d00000000000000000000000000002";
const W: &str = "agent_d2d00000000000000000000000000003";

fn seed_lease(state: &std::sync::Arc<dyn StatePorts>) {
    seed_lease_for(state, M);
}

/// `holder` takes the project's leader lease. A leader agent asks only while
/// it holds the live lease, so the asking leader X holds it in the delegated
/// tests; M stays a second leader that must hear nothing about X's request.
fn seed_lease_for(state: &std::sync::Arc<dyn StatePorts>, holder: &str) {
    let leases = wefton_agents::lease_store::lease_store(
        state.clone(),
        Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
    )
    .expect("lease store binds");
    wefton_agents::lease_store::acquire_lease(
        &leases,
        awake::PROJECT,
        holder,
        "human:test",
        Duration::from_secs(600),
        SystemTime::now(),
    )
    .expect("the leadership lease is taken");
}

fn agent_extra() -> Vec<(&'static str, JsonValue)> {
    vec![
        (
            "createdAt",
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        ),
        (
            "modelSelection",
            JsonValue::Object(
                [
                    ("model".to_string(), JsonValue::String("explicit".into())),
                    ("effort".to_string(), JsonValue::String("explicit".into())),
                ]
                .into(),
            ),
        ),
    ]
}

fn seed_agents(install: &awake::Install) {
    let store = install.project_store();
    let extra = agent_extra();
    awake::insert_agent(store, &install.repo, M, "leader", &extra);
    awake::insert_agent(store, &install.repo, X, "leader", &extra);
    awake::insert_agent(store, &install.repo, W, "worker", &extra);
}

fn state_of(install: &awake::Install) -> std::sync::Arc<dyn StatePorts> {
    install.set.state_inputs().unwrap().state.clone()
}

fn ask(
    agent: &str,
    actor: &str,
    from: Option<&str>,
    request_id: &str,
) -> wefton_feature_ports::sessions::AskRequest {
    wefton_feature_ports::sessions::AskRequest {
        routing: None,
        agent: agent.into(),
        text: "write the report".into(),
        actor: actor.into(),
        project_id: Some(awake::PROJECT.into()),
        from: from.map(str::to_string),
        request_id: Some(request_id.into()),
        task: None,
        task_assign: false,
        task_tier: None,
        write: false,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: None,
        context: None,
        ignore_quota: false,
        kind: None,
        files: Vec::new(),
    }
}

fn text_of(result: &JsonValue, key: &str) -> String {
    match result {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            other => panic!("{key}: {other:?}"),
        },
        other => panic!("ask result: {other:?}"),
    }
}

#[test]
fn real_iso_b2d_wake_delegated_run_completion_goes_to_asker() {
    let install = awake::install();
    seed_agents(&install);
    let state = state_of(&install);
    seed_lease_for(&state, X);
    let request_id = "req-delegate-1";
    let request = ask(W, &format!("agent:{X}"), None, request_id);

    if let Err(error) = install.set.handles().begin_ask(&request) {
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("message_sender_actor_mismatch".into())),
            "A3 admission rejection must identify the sender-default regression"
        );
        panic!("A3 admission rejected with asserted message_sender_actor_mismatch: {error:?}");
    }

    let store = install.project_store();
    let runs = store.list("runs", &|_| true).unwrap();
    let run_from = runs.first().and_then(|row| match row.fields.get("from") {
        Some(JsonValue::String(from)) => Some(from.as_str()),
        _ => None,
    });
    assert_eq!(run_from, Some(X), "the run row pins the asker X");
    assert_eq!(runs.len(), 1, "one run row stored");
    let messages = store.list("messages", &|_| true).unwrap();
    let message_from = messages
        .first()
        .and_then(|row| match row.fields.get("from") {
            Some(JsonValue::String(from)) => Some(from.as_str()),
            _ => None,
        });
    assert_eq!(
        message_from,
        Some(X),
        "the request sender is the asking agent X"
    );
    assert_eq!(messages.len(), 1, "one request message stored");

    let service = awake::runner_service(&install, awake::wake_config(&install, 8, 20), None);
    awake::run_once(&service).expect("round runs");
    assert!(
        awake::live()
            .spawn_calls()
            .iter()
            .any(|call| call.agent == W),
        "the worker run actually started before completion routing"
    );
    let settled = messages
        .first()
        .and_then(|row| match row.fields.get("message_id") {
            Some(JsonValue::String(id)) => Some(awake::settled_reply(store, id)),
            _ => None,
        })
        .unwrap_or(false);
    assert!(
        settled,
        "settled reply recorded for the request {request_id}"
    );
    let to_m: Vec<_> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| row.fields.get("to") == Some(&JsonValue::String(M.into())))
        .collect();
    assert!(
        to_m.is_empty(),
        "no message to the lease holder M from W or about this request: {to_m:?}"
    );
}

#[test]
fn b2d_wake_delegated_named_from_used() {
    let install = awake::install();
    seed_agents(&install);
    let state = state_of(&install);
    seed_lease_for(&state, X);
    let request = ask(W, &format!("agent:{X}"), Some(X), "req-delegate-2");
    let result = install
        .set
        .handles()
        .begin_ask(&request)
        .expect("named sender wins");
    assert_eq!(text_of(&result, "agentId"), W);
    let store = install.project_store();
    let messages = store.list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].fields.get("from"),
        Some(&JsonValue::String(X.into())),
        "a named --from is the sender even for an agent principal"
    );
}

#[test]
fn wp_d3_human_ask_defaults_to_leader() {
    let install = awake::install();
    seed_agents(&install);
    let state = state_of(&install);
    seed_lease(&state);
    let request = ask(W, "human:operator", None, "req-delegate-3");
    let result = install
        .set
        .handles()
        .begin_ask(&request)
        .expect("human ask accepted");
    let store = install.project_store();
    let messages = store.list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].fields.get("from"),
        Some(&JsonValue::String(M.into())),
        "a human without --from is sent by the current leader"
    );
    let _ = result;
}

#[test]
fn wp_d4_human_ask_without_leader_refused() {
    let install = awake::install();
    seed_agents(&install);
    let request = ask(W, "human:operator", None, "req-delegate-4");
    let error = install
        .set
        .handles()
        .begin_ask(&request)
        .expect_err("no sender without a leader");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("ask_sender_unresolved".into())),
        "refusal names ask_sender_unresolved: {error:?}"
    );
    assert!(
        error
            .message
            .contains("wefton agent spawn --name <name> --role leader --seat --project"),
        "refusal names the exact spawn command: {}",
        error.message
    );
    assert!(
        error.message.contains("--actor human:operator"),
        "refusal names the actor: {}",
        error.message
    );
    let store = install.project_store();
    assert!(
        store.list("messages", &|_| true).unwrap().is_empty(),
        "nothing written"
    );
    assert!(
        store.list("runs", &|_| true).unwrap().is_empty(),
        "nothing written"
    );
}

#[test]
fn wp_d6_delegated_failed_run_notice_goes_to_asker() {
    let install = awake::install_recording_clock();
    seed_agents(&install);
    let state = state_of(&install);
    seed_lease_for(&state, X);
    let request = ask(W, &format!("agent:{X}"), None, "req-delegate-6");

    if let Err(error) = install.set.handles().begin_ask(&request) {
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("message_sender_actor_mismatch".into())),
            "D6 admission rejection must identify the sender-default regression"
        );
        panic!("D6 admission rejected with asserted message_sender_actor_mismatch: {error:?}");
    }
    awake::live().fail_agent(W);
    if !cfg!(feature = "stall-zero-b") {
        // Each turn takes the message before its process fails.
        awake::live().take_before_failing(state.clone());
    }
    let service = awake::runner_service(&install, awake::wake_config(&install, 8, 20), None);
    awake::run_once(&service).expect("first round runs");
    assert!(
        awake::live()
            .spawn_calls()
            .iter()
            .any(|call| call.agent == W),
        "the worker run actually started before failure routing"
    );
    let store = install.project_store();
    if cfg!(feature = "stall-zero-b") {
        use wefton_contracts::stall_zero::{EndClass, LivenessSnapshotV1};
        use wefton_state_ports::stall_zero::{DISPATCHES, DispatchLedger, decode};
        let ledger = DispatchLedger::new(store, awake::PROJECT);
        let row = store
            .list(DISPATCHES, &|_| true)
            .unwrap()
            .into_iter()
            .map(|row| decode::<LivenessSnapshotV1>(&row).unwrap())
            .find(|row| row.dispatch.request_id == "req-delegate-6")
            .expect("delegated dispatch");
        let end = ledger.end(&row.dispatch.dispatch_id).unwrap().unwrap();
        assert_eq!(end.requester, format!("agent:{X}"));
        assert_eq!(end.evidence.class, EndClass::Failed);
        assert_eq!(end.evidence.reason, "wake_child_failed");
        let head = ledger.event_head().unwrap();
        let begin = end.project_seq - 1;
        assert_eq!(
            ledger
                .read_events(begin, head, &format!("agent:{X}"), false)
                .unwrap()
                .len(),
            1
        );
        assert!(
            ledger
                .read_events(begin, head, &format!("agent:{M}"), false)
                .unwrap()
                .is_empty()
        );
        awake::run_once(&service).expect("second round runs");
        assert_eq!(ledger.event_head().unwrap(), head);
        assert_eq!(
            awake::live()
                .spawn_calls()
                .iter()
                .filter(|call| call.agent == W)
                .count(),
            1
        );
        return;
    }
    awake::exhaust_retries(&install, &service, W);
    let blockers: Vec<_> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.fields.get("type") == Some(&JsonValue::String("BLOCKER".into()))
                && row.fields.get("to") == Some(&JsonValue::String(X.into()))
        })
        .collect();
    assert_eq!(
        blockers.len(),
        1,
        "one BLOCKER to the asker X: {blockers:?}"
    );
    let failed: Vec<_> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| row.fields.get("delivery_state") == Some(&JsonValue::String("FAILED".into())))
        .collect();
    assert_eq!(failed.len(), 1, "the stopped request is marked FAILED");
    let to_m: Vec<_> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| row.fields.get("to") == Some(&JsonValue::String(M.into())))
        .collect();
    assert!(
        to_m.is_empty(),
        "no failure notice to the lease holder M: {to_m:?}"
    );
}
