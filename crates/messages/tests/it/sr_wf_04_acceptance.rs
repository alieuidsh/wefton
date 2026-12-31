//! ACCEPTANCE:
use crate::dispatch_harness::*;
use crate::slot_harness as full_slot_fixture;
use std::{collections::BTreeMap, sync::Arc};
use wefton_feature_ports::compose::compose_dispatch::{DispatchOutcome, apply_dispatch_reply};
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts};

fn setup(actor: &str) -> (Fx, String, compose::ServiceGraph, compose::ServiceHandles) {
    let f = fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "d1", "r1"]);
    let mut request = req(actor);
    request.assignee_agent_id = Some("d1".into());
    let id = must_create(&f, &request).id;
    f.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let sender = wefton_messages::msg_send::message_sender(
        f.state.clone(),
        f.agents.clone(),
        f.tasks.clone(),
        f.clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(
        f.state.clone(),
        f.agents.clone(),
        Arc::new(Tokens),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        f.state.clone(),
        f.agents.clone(),
        query.clone(),
        f.clock.clone(),
    );
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        f.state.clone(),
        f.clock.clone(),
    );
    let messages = wefton_messages::message_service::message_service_facade(
        sender,
        query,
        f.tasks.clone(),
        waiter,
        settlement,
        f.agents.clone(),
    );
    compose::bind_service(&h, BoundService::Agents(f.agents.clone())).unwrap();
    compose::bind_service(&h, BoundService::Messages(Arc::new(messages))).unwrap();
    for (slot, svc) in full_slot_fixture::services_of(&full_slot_fixture::new_mock()) {
        if slot != ServiceSlot::Agents && slot != ServiceSlot::Messages {
            compose::bind_service(&h, svc).unwrap();
        }
    }
    let hook: compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    compose::register_service_open_recovery(&h, &hook).unwrap();
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    compose::open_service_graph(&mut graph, &deadline).unwrap();
    (f, id, graph, h)
}

fn dispatch_text(id: &str, seat: &str, tier: &str) -> String {
    format!("DISPATCH {id}: seat {seat}; tier {tier}; review full; reviewer r1")
}

fn seed_after_fail(f: &Fx, id: &str, tier: &str, fails: u64, last_worker: &str) {
    raw_set(f, id, "tier", JsonValue::String(tier.into()));
    raw_set(
        f,
        id,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(fails)),
    );
    raw_set(
        f,
        id,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(fails)),
    );
    raw_set(
        f,
        id,
        "tierLastWorker",
        JsonValue::String(last_worker.into()),
    );
}

fn audit_count(f: &Fx, action: &str) -> usize {
    audit_events(f)
        .iter()
        .filter(|e| {
            matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String(action.into())))
        })
        .count()
}

fn reason_of(err: &wefton_foundation::core_error::WeftonError) -> Option<String> {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

#[test]
fn t3_directive_dispatches_to_t3_seat_class_and_bad_tiers_refused() {
    let (f, id, _g, h) = setup(LEAD);
    let text = dispatch_text(&id, "worker-1", "T3");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "wf04-t3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T3".into())
    );
    assert_eq!(
        stored_field(&f, &id, "tierSeatClass"),
        JsonValue::String("T3".into())
    );
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1);

    for (reply, tier) in [("wf04-t4", "T4"), ("wf04-tx", "TX")] {
        let (f2, id2, _g2, h2) = setup(LEAD);
        let text = dispatch_text(&id2, "worker-1", tier);
        assert_eq!(
            apply_dispatch_reply(
                &h2,
                PROJECT,
                "d1",
                &id2,
                reply,
                Some(&crate::said_final(&text))
            )
            .unwrap(),
            DispatchOutcome::Unusable {
                reason: "dispatch_tier_invalid".into(),
                notified: true
            },
            "tier {tier} must be refused with dispatch_tier_invalid"
        );
        assert_eq!(
            stored_field(&f2, &id2, "assignee"),
            JsonValue::String("d1".into())
        );
        assert!(f2.agents.queue.lock().unwrap().is_empty());
    }
}

#[test]
fn same_ticket_fields_route_to_same_tier_every_time() {
    let mut seen = Vec::new();
    for _ in 0..2 {
        let (f, id, _g, h) = setup(LEAD);
        seed_after_fail(&f, &id, "T1", 2, WORKER_ID);
        let text = dispatch_text(&id, "worker-2", "T2");
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "wf04-det",
            Some(&crate::said_final(&text)),
        )
        .unwrap();
        seen.push((
            stored_field(&f, &id, "tier"),
            stored_field(&f, &id, "tierSeatClass"),
        ));
    }
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[0].0, JsonValue::String("T2".into()));
    assert_eq!(seen[0].1, JsonValue::String("T2".into()));
}

#[test]
fn first_fail_resumes_same_worker() {
    let (f, id, _g, h) = setup(LEAD);
    seed_after_fail(&f, &id, "T1", 1, WORKER_ID);
    let text = dispatch_text(&id, "worker-1", "T1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "wf04-f1",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T1".into())
    );
    assert_eq!(
        stored_field(&f, &id, "redesignRequired"),
        JsonValue::Bool(false)
    );

    let (f2, id2, _g2, h2) = setup(LEAD);
    seed_after_fail(&f2, &id2, "T1", 1, WORKER_ID);
    let text = dispatch_text(&id2, "worker-2", "T1");
    let err = apply_dispatch_reply(
        &h2,
        PROJECT,
        "d1",
        &id2,
        "wf04-f1-wrong",
        Some(&crate::said_final(&text)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err).as_deref(),
        Some("dispatch_resume_same_worker_required")
    );
    assert!(err.message.contains("same worker"), "{}", err.message);
    assert!(err.message.contains("同一位工作者"), "{}", err.message);
    assert!(f2.agents.queue.lock().unwrap().is_empty());
}

#[test]
fn second_fail_requires_redesign_new_worker_at_next_tier() {
    let (f, id, _g, h) = setup(LEAD);
    seed_after_fail(&f, &id, "T1", 2, WORKER_ID);
    let text = dispatch_text(&id, "worker-2", "T2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "wf04-f2",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER2_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T2".into())
    );
    assert_eq!(
        stored_field(&f, &id, "tierSeatClass"),
        JsonValue::String("T2".into())
    );
    assert_eq!(
        stored_field(&f, &id, "redesignRequired"),
        JsonValue::Bool(true)
    );
    assert_eq!(
        stored_field(&f, &id, "tierStepUpCount"),
        JsonValue::Number(JsonNumber::Unsigned(1))
    );

    let (f2, id2, _g2, h2) = setup(LEAD);
    seed_after_fail(&f2, &id2, "T1", 2, WORKER_ID);
    let text = dispatch_text(&id2, "worker-1", "T2");
    let err = apply_dispatch_reply(
        &h2,
        PROJECT,
        "d1",
        &id2,
        "wf04-f2-same",
        Some(&crate::said_final(&text)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err).as_deref(),
        Some("dispatch_redesign_new_worker_required")
    );
    assert!(err.message.contains("new worker"), "{}", err.message);
    assert!(err.message.contains("新工作者"), "{}", err.message);
    assert!(f2.agents.queue.lock().unwrap().is_empty());

    // At T3 the step-up is capped: a new worker at T3, never past T3.
    let (f3, id3, _g3, h3) = setup(LEAD);
    seed_after_fail(&f3, &id3, "T3", 2, WORKER_ID);
    let text = dispatch_text(&id3, "worker-2", "T3");
    assert_eq!(
        apply_dispatch_reply(
            &h3,
            PROJECT,
            "d1",
            &id3,
            "wf04-f2-t3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER2_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f3, &id3, "tier"),
        JsonValue::String("T3".into())
    );
}

#[test]
fn third_fail_returns_to_leader_once_without_loop() {
    let (f, id, _g, h) = setup(LEAD);
    seed_after_fail(&f, &id, "T1", 3, WORKER_ID);
    let text = dispatch_text(&id, "worker-1", "T1");
    let err = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "wf04-f3",
        Some(&crate::said_final(&text)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err).as_deref(),
        Some("dispatch_returned_to_leader")
    );
    assert!(err.message.contains("leader"), "{}", err.message);
    assert!(err.message.contains("負責人"), "{}", err.message);
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(LEAD.into())
    );
    assert_eq!(
        stored_field(&f, &id, "tierReturnedToLeader"),
        JsonValue::Bool(true)
    );
    assert_eq!(audit_count(&f, "task.returned"), 1);
    assert!(f.agents.queue.lock().unwrap().is_empty());

    let err2 = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "wf04-f3-again",
        Some(&crate::said_final(&text)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err2).as_deref(),
        Some("dispatch_returned_to_leader")
    );
    assert_eq!(
        audit_count(&f, "task.returned"),
        1,
        "return happens once only"
    );
    assert!(f.agents.queue.lock().unwrap().is_empty());
}

#[test]
fn exhausted_budget_stops_before_next_launch_with_spend_in_audit() {
    let (f, id, _g, h) = setup(LEAD);
    let budget = JsonValue::Object(BTreeMap::from([(
        "limits".into(),
        JsonValue::Object(BTreeMap::from([(
            "task_budget".into(),
            JsonValue::Object(BTreeMap::from([(
                "max_model_calls".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            )])),
        )])),
    )]));
    f.state
        .store()
        .update("projects", PROJECT, None, &mut |record| {
            record.fields.insert("policy".into(), budget.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();

    let text = dispatch_text(&id, "worker-1", "T1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "wf04-b1",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "budgetModelCallsSpent"),
        JsonValue::Number(JsonNumber::Unsigned(1))
    );
    assert_eq!(
        stored_field(&f, &id, "budgetMaxModelCalls"),
        JsonValue::Number(JsonNumber::Unsigned(1))
    );
    let audit = format!("{:?}", audit_events(&f));
    assert!(
        audit.contains("budgetModelCallsSpent"),
        "spend in audit: {audit}"
    );
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1);

    let text2 = dispatch_text(&id, "worker-2", "T1");
    let err = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "wf04-b2",
        Some(&crate::said_final(&text2)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err).as_deref(),
        Some("dispatch_budget_exhausted")
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(WORKER_ID.into())
    );
    let guide = include_str!("../../../../assets/skills/wefton-dispatch/SKILL.md");
    assert!(guide.contains("Check the current assignee"));
    // Language ruling: skill files agents get are English only.
    assert!(!guide.contains("確認目前的受派者"));
    assert!(!guide.contains("returns ownership to the leader"));
    assert!(err.message.contains("budget"), "{}", err.message);
    assert!(err.message.contains("預算"), "{}", err.message);
    // The refusal names the cap and the setting that raises it.
    for expected in [
        "task_budget",
        "max_model_calls",
        "wefton settings set task_budget",
    ] {
        assert!(
            err.message.contains(expected),
            "missing {expected:?} in {}",
            err.message
        );
    }
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1, "no new launch");
    assert_eq!(audit_count(&f, "task.dispatch_budget_exhausted"), 1);
    let audit = format!("{:?}", audit_events(&f));
    assert!(
        audit.contains("budgetModelCallsSpent"),
        "spend in audit: {audit}"
    );
    assert!(audit.contains("1"), "spend value in audit: {audit}");

    let err3 = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "wf04-b3",
        Some(&crate::said_final(&text2)),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&err3).as_deref(),
        Some("dispatch_budget_exhausted")
    );
    assert_eq!(audit_count(&f, "task.dispatch_budget_exhausted"), 1);
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1);
}
