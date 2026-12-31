#![cfg(target_os = "linux")]

use super::auto_wake_fixture as fixture;

use fixture::{insert_agent, insert_message, install, message_delivery, settled_reply, shared};
use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;

fn body_text(value: &str) -> BTreeMap<String, JsonValue> {
    [("text".to_string(), JsonValue::String(value.into()))]
        .into_iter()
        .collect()
}

#[test]
fn real_iso_c6_poll_hops_handle_every_queued_message() {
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
        "msg_00000000000000000000000000000061",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("first"),
        1,
        None,
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000062",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("second"),
        2,
        None,
    );
    insert_message(
        store,
        "msg_00000000000000000000000000000063",
        "human:test",
        "agent_10000000000000000000000000000001",
        "TASK_ASSIGN",
        body_text("third"),
        3,
        None,
    );
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    let request = SessionHostRequest {
        agent: "agent_10000000000000000000000000000001".into(),
        project: Some(fixture::PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: Some(200),
        max_hops: Some(2),
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: false,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(60_000),
        run_id: None,
        data_dir: None,
    };
    install.set.handles().run_host(&request).expect("host runs");
    let sent = shared().sent_messages.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "both hops handled by one host: {sent:?}");
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000063"),
        "QUEUED"
    );
    assert!(sent.contains(&"msg_00000000000000000000000000000061".to_string()));
    assert!(sent.contains(&"msg_00000000000000000000000000000062".to_string()));
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000061"),
        "ACKNOWLEDGED"
    );
    assert!(
        settled_reply(store, "msg_00000000000000000000000000000061"),
        "first reply settled"
    );
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000062"),
        "ACKNOWLEDGED"
    );
    assert!(
        settled_reply(store, "msg_00000000000000000000000000000062"),
        "second reply settled"
    );
}

#[test]
fn real_iso_idle_deadline_bounds_poll_sleep() {
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    let install = fixture::install_recording_clock();
    let store = install.project_store();
    let agent = "agent_10000000000000000000000000000001";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000071",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("first"),
        1,
        None,
    );
    let request = SessionHostRequest {
        agent: agent.into(),
        project: Some(fixture::PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: Some(1500),
        max_hops: Some(2),
        idle_exit_ms: Some(1),
        instructions: None,
        no_instructions: false,
        once: false,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(60_000),
        run_id: None,
        data_dir: None,
    };
    install.set.handles().run_host(&request).expect("host runs");
    let sleeps = shared().clock_sleeps.lock().unwrap().clone();
    assert_eq!(
        sleeps.last(),
        Some(&1),
        "idle deadline must bound the final poll sleep to the 1 ms idle window, got sleeps: {sleeps:?}"
    );
    assert_eq!(shared().sends.load(std::sync::atomic::Ordering::SeqCst), 1);
}
