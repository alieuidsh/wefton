use crate::budget_fakes::*;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::StoredRecord;
use wefton_usage::budget::{
    BudgetConfig, BudgetLimits, BudgetOnExceed, BudgetScope, BudgetStatus, TurnReservation,
    TurnReservationRequest, budget_usage, reserve_turn, reset_budget,
};

fn request(message: &str, agent: &str, now: u64) -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: agent.into(),
        message_id: message.into(),
        attempt: 0,
        now: ms(now),
    }
}
fn limits(runtime: u64, agent: Option<u64>) -> BudgetLimits {
    BudgetLimits {
        runtimes: BTreeMap::new(),
        default: Some(BudgetConfig {
            max_turns: runtime,
            per_agent_max_turns: agent,
            window_minutes: Some(60),
        }),
        on_exceed: BudgetOnExceed::Hold,
    }
}
fn seed(id: &str, timestamp: &str, agent: &str, message: &str, wrapper: &str) -> StoredRecord {
    StoredRecord {
        id: wrapper.into(),
        version: 1,
        fields: BTreeMap::from([
            ("kind".into(), JsonValue::String("reservation".into())),
            ("id".into(), JsonValue::String(id.into())),
            ("ts".into(), JsonValue::String(timestamp.into())),
            (
                "runtimePluginId".into(),
                JsonValue::String("runtime.r".into()),
            ),
            ("agentId".into(), JsonValue::String(agent.into())),
            ("messageId".into(), JsonValue::String(message.into())),
            ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("projectId".into(), JsonValue::String("p1".into())),
        ]),
    }
}

#[test]
fn capped_results_match_erratum() {
    let (ledger, store, messages, _) = fixture(agents(vec![binding("runtime.r")], None));
    let policy = limits(2, Some(2));
    let t0 = 1_794_614_400_000;
    let a = reserve_turn(&ledger, &request("m1", "a1", t0), &policy).unwrap();
    let r0 = a.reservation_id.clone().expect("id");
    assert!(!r0.is_empty());
    assert_eq!(
        budget_usage(&ledger, "p1", "runtime.r", &policy, ms(t0)).unwrap(),
        BudgetStatus {
            channel: None,
            used: 1,
            max: Some(2),
            remaining: Some(1),
            window_start: Some(ms(1_794_610_800_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            per_agent: BTreeMap::from([("a1".into(), 1)]),
            held_messages: Vec::new(),
        }
    );
    let b = reserve_turn(&ledger, &request("m1", "a1", t0 + 1_000), &policy).unwrap();
    let h = reserve_turn(&ledger, &request("m2", "a1", t0 + 1_000), &policy).unwrap();
    let r1 = h.reservation_id.clone().expect("second id");
    assert!(!r1.is_empty() && r0 != r1);
    let c = reserve_turn(&ledger, &request("m1", "a1", t0 + 2_000), &policy).unwrap();
    let expected = [
        TurnReservation {
            ok: true,
            reservation_id: Some(r0.clone()),
            used: 1,
            max: Some(2),
            window_start: Some(ms(1_794_610_800_000)),
            window_ends: None,
            scope: None,
        },
        TurnReservation {
            ok: true,
            reservation_id: Some(r0.clone()),
            used: 1,
            max: Some(2),
            window_start: Some(ms(1_794_610_801_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            scope: None,
        },
        TurnReservation {
            ok: true,
            reservation_id: Some(r1),
            used: 2,
            max: Some(2),
            window_start: Some(ms(1_794_610_801_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            scope: None,
        },
        TurnReservation {
            ok: true,
            reservation_id: Some(r0),
            used: 2,
            max: Some(2),
            window_start: Some(ms(1_794_610_802_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            scope: None,
        },
    ];
    assert_eq!([a, b, h, c], expected);
    let rows = store.rows.lock().unwrap().clone();
    let mut expected_rows = vec![
        seed(
            expected[0].reservation_id.as_deref().unwrap(),
            "2026-11-14T00:00:00.000Z",
            "a1",
            "m1",
            &rows[0].id,
        ),
        seed(
            expected[2].reservation_id.as_deref().unwrap(),
            "2026-11-14T00:00:01.000Z",
            "a1",
            "m2",
            &rows[1].id,
        ),
    ];
    for (row, expected) in rows.iter().zip(&mut expected_rows) {
        assert_eq!(
            expected.fields.remove("id"),
            Some(JsonValue::String(row.id.clone()))
        );
    }
    assert!(rows == expected_rows, "complete admitted reservation rows");
    assert_eq!(messages.send_count(), 0);
}

#[test]
fn seeded_refusals_match_erratum() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("runtime.r")], None));
    let seed40 = seed(
        "seed-40",
        "2026-11-13T23:40:00.000Z",
        "a2",
        "seed-m40",
        "seed-row-40",
    );
    let seed50 = seed(
        "seed-50",
        "2026-11-13T23:50:00.000Z",
        "a1",
        "seed-m50",
        "seed-row-50",
    );
    *store.rows.lock().unwrap() = vec![seed40.clone(), seed50.clone()];
    let d = reserve_turn(
        &ledger,
        &request("m1", "a1", 1_794_614_400_000),
        &limits(2, None),
    )
    .unwrap();
    let d1 = reserve_turn(
        &ledger,
        &request("m2", "a1", 1_794_614_401_000),
        &limits(2, None),
    )
    .unwrap();
    assert_eq!(
        [d, d1],
        [
            TurnReservation {
                ok: false,
                reservation_id: None,
                used: 2,
                max: Some(2),
                window_start: Some(ms(1_794_610_800_000)),
                window_ends: Some(ms(1_794_616_800_000)),
                scope: Some(BudgetScope::Runtime)
            },
            TurnReservation {
                ok: false,
                reservation_id: None,
                used: 2,
                max: Some(2),
                window_start: Some(ms(1_794_610_801_000)),
                window_ends: Some(ms(1_794_616_800_000)),
                scope: Some(BudgetScope::Runtime)
            },
        ]
    );
    assert!(
        *store.rows.lock().unwrap() == vec![seed40, seed50.clone()],
        "runtime refusal preserves seeds"
    );
    *store.rows.lock().unwrap() = vec![seed50.clone()];
    let e = reserve_turn(
        &ledger,
        &request("m1", "a1", 1_794_614_400_000),
        &limits(3, Some(1)),
    )
    .unwrap();
    assert_eq!(
        e,
        TurnReservation {
            ok: false,
            reservation_id: None,
            used: 1,
            max: Some(1),
            window_start: Some(ms(1_794_610_800_000)),
            window_ends: Some(ms(1_794_617_400_000)),
            scope: Some(BudgetScope::Agent)
        }
    );
    assert!(
        *store.rows.lock().unwrap() == vec![seed50],
        "agent refusal preserves seed"
    );
}

#[test]
fn reopen_replays_identity_and_late_charge() {
    let (ledger, store, messages, audit) = fixture(agents(vec![binding("runtime.r")], None));
    let policy = limits(2, Some(2));
    let first = reserve_turn(&ledger, &request("m1", "a1", 1_794_614_400_000), &policy).unwrap();
    let id = first.reservation_id.unwrap();
    let before = store.rows.lock().unwrap().clone();
    drop((ledger, messages, audit));
    let (ledger, store, messages, audit) =
        fixture_with_store(agents(vec![binding("runtime.r")], None), store);
    let b = reserve_turn(&ledger, &request("m1", "a1", 1_794_614_401_000), &policy).unwrap();
    assert_eq!(
        b,
        TurnReservation {
            ok: true,
            reservation_id: Some(id.clone()),
            used: 1,
            max: Some(2),
            window_start: Some(ms(1_794_610_801_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            scope: None
        }
    );
    assert!(
        *store.rows.lock().unwrap() == before,
        "reopen preserves committed rows"
    );
    let uncapped = BudgetLimits {
        runtimes: BTreeMap::new(),
        default: None,
        on_exceed: BudgetOnExceed::Hold,
    };
    assert_eq!(
        reserve_turn(&ledger, &request("m1", "a1", 1_794_614_401_000), &uncapped).unwrap(),
        TurnReservation {
            ok: true,
            reservation_id: Some(id.clone()),
            used: 1,
            max: None,
            window_start: None,
            window_ends: None,
            scope: None
        }
    );
    let i = reserve_turn(
        &ledger,
        &request("m2", "a1", 1_794_614_401_000),
        &limits(1, None),
    )
    .unwrap();
    assert_eq!(
        i,
        TurnReservation {
            ok: false,
            reservation_id: None,
            used: 1,
            max: Some(1),
            window_start: Some(ms(1_794_610_801_000)),
            window_ends: Some(ms(1_794_618_000_000)),
            scope: Some(BudgetScope::Runtime)
        }
    );
    drop((ledger, messages, audit));
    let (ledger, store, messages, audit) =
        fixture_with_store(agents(vec![binding("runtime.r")], None), store);
    let late = 1_794_621_600_000;
    let j = reserve_turn(&ledger, &request("m1", "a1", late), &limits(1, None)).unwrap();
    let k = reserve_turn(&ledger, &request("m2", "a1", late), &limits(1, None)).unwrap();
    let l = reserve_turn(&ledger, &request("m2", "a1", late), &limits(3, Some(1))).unwrap();
    let expected_j = TurnReservation {
        ok: true,
        reservation_id: Some(id.clone()),
        used: 1,
        max: Some(1),
        window_start: Some(ms(1_794_618_000_000)),
        window_ends: None,
        scope: None,
    };
    assert_eq!(j, expected_j);
    assert_eq!(
        k,
        TurnReservation {
            ok: false,
            reservation_id: None,
            used: 1,
            max: Some(1),
            window_start: Some(ms(1_794_618_000_000)),
            window_ends: None,
            scope: Some(BudgetScope::Runtime)
        }
    );
    assert_eq!(
        l,
        TurnReservation {
            ok: false,
            reservation_id: None,
            used: 1,
            max: Some(1),
            window_start: Some(ms(1_794_618_000_000)),
            window_ends: None,
            scope: Some(BudgetScope::Agent)
        }
    );
    assert!(
        *store.rows.lock().unwrap() == before,
        "expired replay preserves reservation"
    );
    assert_eq!(
        reset_budget(&ledger, "p1", "runtime.r", "human:x", ms(1_794_619_800_000))
            .unwrap()
            .epoch,
        1
    );
    let after_reset = store.rows.lock().unwrap().clone();
    drop((ledger, messages, audit));
    let (ledger, store, messages, _) =
        fixture_with_store(agents(vec![binding("runtime.r")], None), store);
    assert_eq!(
        reserve_turn(&ledger, &request("m1", "a1", late), &limits(1, None)).unwrap(),
        expected_j
    );
    assert!(
        *store.rows.lock().unwrap() == after_reset,
        "reset reopen preserves committed rows"
    );
    assert_eq!(messages.send_count(), 0);
}

#[test]
fn malformed_project_identity_fails_without_append() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("runtime.r")], None));
    let valid = seed("legacy", "2026-11-14T00:00:00.000Z", "a1", "m1", "wrapper");
    for value in [
        None,
        Some(JsonValue::String(String::new())),
        Some(JsonValue::Null),
    ] {
        let mut bad = valid.clone();
        if let Some(value) = value {
            bad.fields.insert("projectId".into(), value);
        } else {
            bad.fields.remove("projectId");
        }
        let before = vec![bad];
        *store.rows.lock().unwrap() = before.clone();
        let error = reserve_turn(
            &ledger,
            &request("m2", "a1", 1_794_614_401_000),
            &limits(2, None),
        )
        .expect_err("invalid project identity");
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        let error = budget_usage(
            &ledger,
            "p1",
            "runtime.r",
            &limits(2, None),
            ms(1_794_614_401_000),
        )
        .expect_err("invalid project identity");
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(
            *store.rows.lock().unwrap() == before,
            "malformed history remains unchanged"
        );
    }
    let mut other = valid;
    other
        .fields
        .insert("projectId".into(), JsonValue::String("other".into()));
    *store.rows.lock().unwrap() = vec![other.clone()];
    let actual = reserve_turn(
        &ledger,
        &request("m1", "a1", 1_794_614_400_000),
        &limits(2, None),
    )
    .expect_err("a nonempty but incorrect project also invalidates the ledger");
    assert_eq!(actual.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        actual.details["reason"],
        JsonValue::String("budget_owner_mismatch".into())
    );
    assert_eq!(*store.rows.lock().unwrap(), vec![other]);
}

#[test]
fn empty_request_identity_does_not_poison_history() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("runtime.r")], None));
    let policy = limits(2, None);
    for field in 0..3 {
        let mut invalid = request("m1", "a1", 1_794_614_400_000);
        match field {
            0 => invalid.runtime_plugin_id.clear(),
            1 => invalid.agent_id.clear(),
            _ => invalid.message_id.clear(),
        }
        let before = store.rows.lock().unwrap().clone();
        let error = reserve_turn(&ledger, &invalid, &policy).expect_err("empty identity");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            *store.rows.lock().unwrap() == before,
            "invalid request does not append"
        );
    }
    let result = reserve_turn(&ledger, &request("m1", "a1", 1_794_614_400_000), &policy).unwrap();
    assert_eq!(result.used, 1);
    assert_eq!(
        budget_usage(&ledger, "p1", "runtime.r", &policy, ms(1_794_614_400_000))
            .unwrap()
            .used,
        1
    );
}

#[test]
fn unlimited_first_reservation_reopens_with_same_result() {
    let (ledger, store, messages, audit) = fixture(agents(vec![binding("runtime.r")], None));
    let policy = BudgetLimits {
        runtimes: BTreeMap::new(),
        default: None,
        on_exceed: BudgetOnExceed::Hold,
    };
    let initial = reserve_turn(&ledger, &request("m1", "a1", 1_794_614_400_000), &policy).unwrap();
    let id = initial.reservation_id.clone().expect("id");
    let expected = TurnReservation {
        ok: true,
        reservation_id: Some(id),
        used: 1,
        max: None,
        window_start: None,
        window_ends: None,
        scope: None,
    };
    assert_eq!(initial, expected);
    let secondary = reserve_turn(
        &ledger,
        &TurnReservationRequest {
            runtime_plugin_id: "example.secondary".into(),
            ..request("m", "a", 1_794_614_400_000)
        },
        &secondary_limits(2, None),
    )
    .unwrap();
    let secondary_id = secondary.reservation_id.clone().expect("secondary id");
    assert!(!secondary_id.is_empty());
    assert_eq!(
        secondary,
        TurnReservation {
            ok: true,
            reservation_id: Some(secondary_id),
            used: 1,
            max: Some(2),
            window_start: None,
            window_ends: None,
            scope: None,
        }
    );
    assert!(
        audit.records().is_empty(),
        "reservation produces no audit events"
    );
    let before = store.rows.lock().unwrap().clone();
    drop((ledger, messages, audit));
    let (ledger, store, messages, _) =
        fixture_with_store(agents(vec![binding("runtime.r")], None), store);
    assert_eq!(
        reserve_turn(&ledger, &request("m1", "a1", 1_794_614_401_000), &policy).unwrap(),
        expected
    );
    assert!(
        *store.rows.lock().unwrap() == before,
        "unlimited reopen preserves rows"
    );
    assert_eq!(messages.send_count(), 0);
}
