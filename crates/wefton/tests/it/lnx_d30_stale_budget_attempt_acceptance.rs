//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::usage::{
    __mint_from_session_grant, PreTurnAdmission, TurnReservationRequest, UsageService,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue as V};
use wefton_state_ports::store::project_lock::ProjectLock;

use crate::harness::Prod;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn work(
    attempt_id: &str,
    turn_id: &str,
    session_id: &str,
    run_id: &str,
) -> wefton_contracts::platform_tree_records::WorkIdentity {
    wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "v1".into(),
        schema_version: 1,
        request_id: "r".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "u".into(),
            data_dir_identity: "d".into(),
            project_id: Some(PROJECT.into()),
        },
        reason_code: "work".into(),
        project_id: PROJECT.into(),
        agent_id: "a1".into(),
        run_id: run_id.into(),
        session_id: session_id.into(),
        turn_id: Some(turn_id.into()),
        attempt_id: attempt_id.into(),
        request_message_ids: vec!["m1".into()],
        task_ids: vec![],
        runtime_id: "runtime.r".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn request(attempt: u32) -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: PROJECT.into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt,
        now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
    }
}

#[test]
fn startup_failure_settles_attempt_and_delivered_attempt_refuses_settlement() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    let state = prod.state_inputs().state.clone();
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                V::Object(BTreeMap::from([(
                    "limits".into(),
                    V::Object(BTreeMap::new()),
                )])),
            );
            Ok(None)
        })
        .unwrap();
    let handles = prod.handles();
    let store = state.project_store(PROJECT).unwrap();
    let lock = ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let token1 = __mint_from_session_grant(PROJECT, "agent:a", &work("w1", "t", "s", "run"));
    let first = handles
        .admit_turn(
            &request(1),
            "agent:a",
            &wefton_contracts::model_ids::SeatPool::new(
                &request(1).runtime_plugin_id,
                None,
                None,
                None,
            ),
            true,
            &token1,
            &lock,
        )
        .unwrap();
    let PreTurnAdmission::Budget(first_value) = &first else {
        panic!("budget admission");
    };
    let first_id = first_value.reservation_id.clone().unwrap();
    assert_eq!(lock.release(), Ok(()));
    assert_eq!(
        handles.refund_start_failure(&request(1), &first_id),
        Ok(true)
    );
    let rows = store.list("budget-attempt-map", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("state"),
        Some(&V::String("not_sent".into()))
    );
    assert_eq!(rows[0].fields.get("reconciled"), Some(&V::Bool(true)));
    let lock = ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let token2 = __mint_from_session_grant(PROJECT, "agent:a", &work("w2", "t2", "s2", "run2"));
    let second = handles
        .admit_turn(
            &request(2),
            "agent:a",
            &wefton_contracts::model_ids::SeatPool::new(
                &request(2).runtime_plugin_id,
                None,
                None,
                None,
            ),
            true,
            &token2,
            &lock,
        )
        .unwrap();
    let PreTurnAdmission::Budget(second_value) = &second else {
        panic!("budget admission");
    };
    let second_id = second_value.reservation_id.clone().unwrap();
    assert_ne!(second_id, first_id);
    assert_eq!(
        handles
            .admit_turn(
                &request(2),
                "agent:a",
                &wefton_contracts::model_ids::SeatPool::new(
                    &request(2).runtime_plugin_id,
                    None,
                    None,
                    None
                ),
                true,
                &token2,
                &lock
            )
            .unwrap(),
        second
    );
    let ledger = store.list("budget_reservations", &|_| true).unwrap();
    let reservations = ledger
        .iter()
        .filter(|row| row.fields.get("kind") == Some(&V::String("reservation".into())))
        .count();
    let refunds: Vec<_> = ledger
        .iter()
        .filter(|row| row.fields.get("kind") == Some(&V::String("refund".into())))
        .collect();
    assert_eq!(reservations, 2);
    assert_eq!(refunds.len(), 1);
    assert_eq!(
        refunds[0].fields.get("reservationId"),
        Some(&V::String(first_id.clone()))
    );
    assert_eq!(lock.release(), Ok(()));
    let row2 = store
        .list("budget-attempt-map", &|row| {
            row.fields.get("attempt") == Some(&V::Number(JsonNumber::Unsigned(2)))
        })
        .unwrap()
        .remove(0);
    store
        .update("budget-attempt-map", &row2.id, None, &mut |entry| {
            entry
                .fields
                .insert("state".into(), V::String("accepted".into()));
            Ok(None)
        })
        .unwrap();
    let refused = handles
        .refund_start_failure(&request(2), &second_id)
        .unwrap_err();
    assert_eq!(
        refused.details.get("reason"),
        Some(&V::String("budget_attempt_evidence_changed".into()))
    );
    assert!(
        refused.message.contains("already settled or delivered"),
        "{refused:?}"
    );
    assert!(
        refused.message.contains("預算嘗試已結清或已送達"),
        "{refused:?}"
    );
    let row2 = store.get("budget-attempt-map", &row2.id).unwrap().unwrap();
    assert_eq!(
        row2.fields.get("state"),
        Some(&V::String("accepted".into()))
    );
    assert_eq!(
        store
            .list("budget_reservations", &|row| row.fields.get("kind")
                == Some(&V::String("refund".into())),)
            .unwrap()
            .len(),
        1
    );
}
