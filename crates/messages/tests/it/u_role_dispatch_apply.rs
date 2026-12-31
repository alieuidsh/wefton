#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[macro_use]
#[path = "../../../testkit/src/slot_fixture.rs"]
mod full_slot_fixture;
use fixture::*;
use std::{collections::BTreeMap, sync::Arc};
use wefton_feature_ports::compose::compose_dispatch::{DispatchOutcome, apply_dispatch_reply};
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts};

type R<T> = Result<T, wefton_foundation::core_error::WeftonError>;
use wefton_contracts::{
    platform_recovery_records as prr, platform_tree_records as ptr, turn_contract as tc,
    usage_outcome_records as uo,
};
use wefton_feature_ports::sessions as se;

struct PlanFault;
impl PlanFault {
    fn note(&self, _: String) {}
}
fn mock_err(_: &str, _: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "injected plan read failure".into(),
        details: Default::default(),
    }
}
mock_impl! { PlanFault, se::SessionService, "SessionService", self;
    fn plan_seats_needed(_p: &str, _t: &str, _a: &str, _s: &[(String, u32)], _tier: &str) -> R<Option<se::SeatsNeededPlan>>;
    fn session_command(_c: &se::SessionCommand) -> R<()>;
    fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> R<tc::TurnResult>;
    fn cancel_turn(_r: &tc::CancellationRequest) -> R<tc::CloseResult>;
    fn close_session(_r: &tc::CloseRequest) -> R<tc::CloseResult>;
    fn assemble_prompt(_s: &str) -> R<se::PromptAssembly>;
    fn claim_work(_i: &ptr::WorkIdentity) -> R<ptr::WorkClaimResult>;
    fn latest_event(_p: &str) -> R<uo::UsageLifecycleEvent>;
    fn run_durations(_p: &str, _ids: &[String]) -> R<Vec<se::RunDuration>>;
    fn ask_agent(_r: &se::AskRequest) -> R<se::AskHandle>;
    fn begin_ask(_r: &se::AskRequest) -> R<se::AskHandle>;
    fn run_status(_r: &str) -> R<se::RunRecord>;
    fn wait_run(_r: &str, _w: std::time::Duration) -> R<se::RunRecord>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<se::RunListRow>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>;
    fn stop_session(_a: &str, _ac: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _fu: bool) -> R<JsonValue>;
    fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn reconcile_runs(_r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>>;
}

fn setup(actor: &str) -> (Fx, String, compose::ServiceGraph, compose::ServiceHandles) {
    setup_with_plan_fault(actor, false)
}
fn setup_with_plan_fault(
    actor: &str,
    plan_fault: bool,
) -> (Fx, String, compose::ServiceGraph, compose::ServiceHandles) {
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
        if slot == ServiceSlot::Sessions && plan_fault {
            compose::bind_service(&h, BoundService::Sessions(Arc::new(PlanFault))).unwrap();
        } else if slot != ServiceSlot::Agents && slot != ServiceSlot::Messages {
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
#[test]
fn dispatch_reply_assigns_and_queues_seat() {
    let (f, id, _graph, h) = setup(LEAD);
    let text =
        format!("BRIEF: PASS\nDISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m1",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(WORKER_ID.into())
    );
    assert_eq!(
        stored_field(&f, &id, "dispatchedBy"),
        JsonValue::String("d1".into())
    );
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T2".into())
    );
    assert!(
        matches!(stored_field(&f, &id, "reviewPlan"), JsonValue::Object(m) if m.get("review") == Some(&JsonValue::String("full".into())) && m.get("reviewer") == Some(&JsonValue::String("r1".into())))
    );
    assert_eq!(
        *f.agents.queue.lock().unwrap(),
        vec![(
            WORKER_ID.into(),
            "agent:d1".into(),
            id,
            "Implement the requested change".into(),
            Some("d1".into()),
            true
        )]
    );
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("task.dispatched".into())) && m.get("actor") == Some(&JsonValue::String("agent:d1".into())))));
}
fn messages(f: &Fx) -> Vec<wefton_state_ports::store::StoredRecord> {
    f.state.store().list("messages", &|_| true).unwrap()
}
#[test]
fn return_reply_goes_to_leader() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("RETURN {id}: needs detail");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m2",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Returned { notified: true }
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(LEAD.into())
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    assert!(format!("{:?}", rows[0].fields).contains("needs detail"));
    assert!(format!("{:?}", rows[0].fields).contains(LEAD_ID));
}
#[test]
fn seats_needed_reply_notifies_leader() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    assert!(format!("{:?}", rows[0].fields).contains("worker x2"));
    assert_eq!(
        wefton_feature_ports::agents::AgentService::roster(f.agents.as_ref(), PROJECT)
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn read_fault_seats_plan_is_not_silently_empty_after_reply() {
    // The bound sessions fixture cannot read a seat plan. The answered
    // directive still reaches the leader with the missing fact named.
    let (f, id, _graph, h) = setup_with_plan_fault(LEAD, true);
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "read-fault-plan",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    let message = format!("{:?}", rows[0].fields);
    assert!(message.contains("worker x2"), "{message}");
    assert!(message.contains("not known"), "{message}");
}

#[test]
fn dispatch_recovers_after_a_creator_notice_without_an_applied_marker() {
    let (f, id, _graph, h) = setup(LEAD);
    let first_reply = format!("SEATS_NEEDED {id}: worker x2");
    apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "notice-retry",
        Some(&crate::said_final(&first_reply)),
    )
    .unwrap();
    let first = messages(&f);
    assert_eq!(first.len(), 1);

    let project = f.state.project_store(PROJECT).unwrap();
    let markers = project.list("dispatch-applied", &|_| true).unwrap();
    assert_eq!(markers.len(), 1);
    project
        .delete("dispatch-applied", &markers[0].id, Some(markers[0].version))
        .unwrap();
    let changed_reply = format!("SEATS_NEEDED {id}: worker x3");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "notice-retry",
            Some(&crate::said_final(&changed_reply))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let replayed = messages(&f);
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].fields, first[0].fields);
    assert!(
        project
            .get("dispatch-applied", &markers[0].id)
            .unwrap()
            .is_some()
    );
}
#[test]
fn human_creator_routes_to_leader_agent() {
    let (f, id, _graph, h) = setup("human:owner");
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m4",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    assert!(format!("{:?}", rows[0].fields).contains(LEAD_ID));
}
fn seed_skill(fx: &Fx, id: &str) {
    fx.state
        .store()
        .insert(
            "skills",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([("hash".into(), JsonValue::String("/s".into()))]),
            },
        )
        .unwrap();
}

#[test]
fn a_dispatch_keeps_every_skill_the_project_has_and_names_the_others() {
    let (f, id, _graph, h) = setup(LEAD);
    let have = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];
    for skill in have {
        seed_skill(&f, skill);
    }
    let text = format!(
        "DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1; skills s1, nope, s2, s3, s4, s5, s6, s7"
    );
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-sk",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        stored_field(&f, &id, "skills"),
        JsonValue::Array(have.map(|id| JsonValue::String(id.into())).to_vec())
    );
    let audit = format!("{:?}", audit_events(&f));
    assert!(audit.contains("skillsDropped") && audit.contains("nope"));
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    let body = format!("{:?}", rows[0].fields);
    assert!(
        body.contains("dispatch skills dropped: nope") && body.contains(LEAD_ID),
        "{body}"
    );
}

#[test]
fn dispatch_without_skills_tells_the_leader_nothing() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    assert!(matches!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-nosel",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched { .. }
    ));
    assert!(messages(&f).is_empty());
}

#[test]
fn non_dispatcher_skills_ignored_and_audited() {
    let (f, id, _graph, h) = setup(LEAD);
    seed_skill(&f, "skill-good");
    let text = format!(
        "DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1; skills skill-good"
    );
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            WORKER_ID,
            &id,
            "m-skref",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Ignored
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("d1".into())
    );
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("dispatch.skills_refused".into())) && m.get("actor") == Some(&JsonValue::String("agent:worker-1".into())))));
}

#[test]
fn non_dispatcher_lines_refused() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            WORKER_ID,
            &id,
            "m5",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Ignored
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("d1".into())
    );
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("dispatch.lines_refused".into())) && m.get("actor") == Some(&JsonValue::String("agent:worker-1".into())))));
}
#[test]
fn unusable_reply_reported() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("RETURN {id}: reason\nSEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m6",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Unusable {
            reason: "dispatch_line_ambiguous".into(),
            notified: true
        }
    );
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("d1".into())
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1);
    assert!(format!("{:?}", rows[0].fields).contains("dispatch_line_ambiguous"));
}
#[test]
fn dispatch_reply_idempotent() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    let first = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m7",
        Some(&crate::said_final(&text)),
    )
    .unwrap();
    let audit_count = audit_events(&f).len();
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m7",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        first
    );
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1);
    assert_eq!(audit_events(&f).len(), audit_count);
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(WORKER_ID.into())
    );
}

#[test]
fn human_creator_without_leader_records_outcome() {
    let (f, id, _graph, h) = setup("human:owner");
    f.agents.remove_member(PROJECT, LEAD_ID);
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m8",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: false }
    );
    assert!(messages(&f).is_empty());
    assert!(stored_has_field(&f, &id, "seatsNeeded"));
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("task.seats_needed".into())))));
}
#[test]
fn unusable_without_leader_is_recorded() {
    let (f, id, _graph, h) = setup("human:owner");
    f.agents.remove_member(PROJECT, LEAD_ID);
    let text = format!("RETURN {id}: reason\nSEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m9",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Unusable {
            reason: "dispatch_line_ambiguous".into(),
            notified: false
        }
    );
    assert!(messages(&f).is_empty());
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("d1".into())
    );
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("dispatch.reply_unusable".into())))));
}
#[test]
fn concurrent_dispatch_reply_is_applied_once() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let (h, id, text, barrier) = (h.clone(), id.clone(), text.clone(), barrier.clone());
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            apply_dispatch_reply(
                &h,
                PROJECT,
                "d1",
                &id,
                "race",
                Some(&crate::said_final(&text)),
            )
            .unwrap()
        }));
    }
    barrier.wait();
    for worker in workers {
        assert_eq!(
            worker.join().unwrap(),
            DispatchOutcome::Dispatched {
                seat: WORKER_ID.into()
            }
        );
    }
    assert_eq!(f.agents.queue.lock().unwrap().len(), 1);
    assert_eq!(audit_events(&f).iter().filter(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("task.dispatched".into())))).count(), 1);
}

#[test]
fn retired_dispatcher_reply_is_ignored_and_audited() {
    let (f, id, _graph, h) = setup(LEAD);
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d-retired",
            &id,
            "m-retired",
            Some(&crate::said_final("invalid"))
        )
        .unwrap(),
        DispatchOutcome::Ignored
    );
    assert!(audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String("dispatch.lines_refused".into())))));
}

#[test]
fn a_decision_that_cannot_be_applied_goes_back_to_the_dispatcher_then_to_the_leader() {
    let (f, id, _graph, h) = setup(LEAD);
    let text = format!("DISPATCH {id}: seat nobody; tier T2; review full; reviewer r1");
    let to = |rows: &[wefton_state_ports::store::StoredRecord], agent: &str| {
        rows.iter()
            .filter(|row| row.fields.get("to") == Some(&JsonValue::String(agent.into())))
            .count()
    };
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-bad-1",
            Some(&crate::said_final(&text))
        )
        .is_err()
    );
    let rows = messages(&f);
    assert_eq!((to(&rows, "d1"), to(&rows, LEAD_ID)), (1, 0), "{rows:?}");
    // The same reply applied twice is one failure.
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-bad-1",
            Some(&crate::said_final(&text))
        )
        .is_err()
    );
    assert_eq!(messages(&f).len(), 1);
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-bad-2",
            Some(&crate::said_final(&text))
        )
        .is_err()
    );
    let rows = messages(&f);
    assert_eq!((to(&rows, "d1"), to(&rows, LEAD_ID)), (1, 1), "{rows:?}");
}

#[test]
fn a_budget_exhausted_ticket_goes_back_to_the_dispatcher_then_to_the_leader() {
    let (f, id, _graph, h) = setup(LEAD);
    f.state
        .store()
        .update("tasks", &id, None, &mut |row| {
            row.fields
                .insert("budgetExhausted".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let text = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    let to = |rows: &[wefton_state_ports::store::StoredRecord], agent: &str| {
        rows.iter()
            .filter(|row| row.fields.get("to") == Some(&JsonValue::String(agent.into())))
            .count()
    };
    let error = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m-poor-1",
        Some(&crate::said_final(&text)),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_budget_exhausted".into())),
        "{error:?}"
    );
    let rows = messages(&f);
    assert_eq!((to(&rows, "d1"), to(&rows, LEAD_ID)), (1, 0), "{rows:?}");
    assert!(
        format!("{:?}", rows[0].fields).contains("budget exhausted"),
        "{rows:?}"
    );
    // The same reply applied twice is one failure.
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-poor-1",
            Some(&crate::said_final(&text))
        )
        .is_err()
    );
    assert_eq!(messages(&f).len(), 1);
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-poor-2",
            Some(&crate::said_final(&text))
        )
        .is_err()
    );
    let rows = messages(&f);
    assert_eq!((to(&rows, "d1"), to(&rows, LEAD_ID)), (1, 1), "{rows:?}");
}

#[test]
fn a_wrong_task_id_is_told_to_the_dispatcher_and_no_id_means_the_turn_task() {
    let (f, id, _graph, h) = setup(LEAD);
    let other = "task_00000000000000000000000000000000";
    let wrong = format!("DISPATCH {other}: seat worker-1; tier T2; review full; reviewer r1");
    assert!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m-wrong",
            Some(&crate::said_final(&wrong))
        )
        .is_err()
    );
    let rows = messages(&f);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].fields.get("to"),
        Some(&JsonValue::String("d1".into()))
    );
    assert!(format!("{:?}", rows[0].fields.get("body")).contains("task id may be left out"));
    let without = "DISPATCH: seat worker-1; tier T2; review full; reviewer r1";
    apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m-short",
        Some(&crate::said_final(without)),
    )
    .unwrap();
    let task = f.state.store().get("tasks", &id).unwrap().unwrap();
    assert_eq!(
        task.fields.get("assignee"),
        Some(&JsonValue::String("worker-1".into()))
    );
}

#[test]
fn second_dispatch_failure_returns_task_to_leader_with_both_reasons() {
    let (f, id, _graph, h) = setup(LEAD);
    let other = "task_00000000000000000000000000000000";
    let first = format!("DISPATCH {other}: seat worker-1; tier T2; review full; reviewer r1");
    let second = format!("DISPATCH {id}: seat nobody; tier T2; review full; reviewer r1");
    let err1 = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m-both-1",
        Some(&crate::said_final(&first)),
    )
    .unwrap_err();
    let err2 = apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m-both-2",
        Some(&crate::said_final(&second)),
    )
    .unwrap_err();
    assert_ne!(err1.message, err2.message);
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(LEAD.into())
    );
    let returned = stored_field(&f, &id, "returnReasons");
    let JsonValue::String(reasons) = returned else {
        panic!("expected returnReasons string, got {returned:?}");
    };
    assert!(reasons.contains(&err1.message), "{reasons}");
    assert!(reasons.contains(&err2.message), "{reasons}");
    let leader_msgs: Vec<_> = messages(&f)
        .into_iter()
        .filter(|row| row.fields.get("to") == Some(&JsonValue::String(LEAD_ID.into())))
        .collect();
    assert_eq!(leader_msgs.len(), 1);
    let text = format!("{:?}", leader_msgs[0].fields.get("body"));
    assert!(text.contains(&err1.message), "{text}");
    assert!(text.contains(&err2.message), "{text}");
}

#[test]
fn seats_needed_tier_uses_directive_then_task_then_t2() {
    let (f, id, _graph, h) = setup(LEAD);
    let explicit = format!("SEATS_NEEDED {id}: worker x1; tier T3");
    apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m-tier-3",
        Some(&crate::said_final(&explicit)),
    )
    .unwrap();
    assert_eq!(
        stored_field(&f, &id, "seatsNeededTier"),
        JsonValue::String("T3".into())
    );

    let (f2, id2, _graph2, h2) = setup(LEAD);
    f2.state
        .store()
        .update("tasks", &id2, None, &mut |row| {
            row.fields
                .insert("tier".into(), JsonValue::String("T1".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let old_with_task_tier = format!("SEATS_NEEDED {id2}: worker x1");
    apply_dispatch_reply(
        &h2,
        PROJECT,
        "d1",
        &id2,
        "m-tier-task",
        Some(&crate::said_final(&old_with_task_tier)),
    )
    .unwrap();
    assert_eq!(
        stored_field(&f2, &id2, "seatsNeededTier"),
        JsonValue::String("T1".into())
    );

    let (f3, id3, _graph3, h3) = setup(LEAD);
    f3.state
        .store()
        .update("tasks", &id3, None, &mut |row| {
            row.fields.remove("tier");
            Ok(Some(row.clone()))
        })
        .unwrap();
    let old_default = format!("SEATS_NEEDED {id3}: worker x1");
    apply_dispatch_reply(
        &h3,
        PROJECT,
        "d1",
        &id3,
        "m-tier-default",
        Some(&crate::said_final(&old_default)),
    )
    .unwrap();
    assert_eq!(
        stored_field(&f3, &id3, "seatsNeededTier"),
        JsonValue::String("T2".into())
    );
}
