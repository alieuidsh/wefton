use crate::budget_fakes;

use budget_fakes::*;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::StoredRecord;
use wefton_usage::budget::{
    BudgetScope, ExhaustionRequest, TurnReservationRequest, announce_budget_exhausted,
    budget_usage, refund_start_failure, reserve_turn, reset_budget,
};

fn is_iso_utc_millis(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    chars.len() == 24
        && chars.iter().enumerate().all(|(index, ch)| match index {
            4 | 7 => *ch == '-',
            10 => *ch == 'T',
            13 | 16 => *ch == ':',
            19 => *ch == '.',
            23 => *ch == 'Z',
            _ => ch.is_ascii_digit(),
        })
}

#[test]
fn budget_ts_golden_matches_js_to_iso_string() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("p")], None));
    store.rows.lock().unwrap().push(StoredRecord {
        id: "r1".into(),
        version: 1,
        fields: BTreeMap::from([
            ("projectId".into(), JsonValue::String("A".into())),
            ("kind".into(), JsonValue::String("reservation".into())),
            ("id".into(), JsonValue::String("r1".into())),
            (
                "ts".into(),
                JsonValue::String("2026-11-13T04:30:00.000Z".into()),
            ),
            (
                "runtimePluginId".into(),
                JsonValue::String("api.example".into()),
            ),
            ("agentId".into(), JsonValue::String("a1".into())),
            ("messageId".into(), JsonValue::String("m1".into())),
            ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
            ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        ]),
    });
    let limits = wefton_usage::budget::BudgetLimits {
        runtimes: BTreeMap::from([(
            "api.example".into(),
            wefton_usage::budget::BudgetConfig {
                max_turns: 3,
                per_agent_max_turns: None,
                window_minutes: Some(60),
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let within = budget_usage(&ledger, "A", "api.example", &limits, ms(1_794_546_000_000))
        .expect("usage within window");
    assert!(
        within.used == 1,
        "golden timestamp counts within the window"
    );
    assert!(
        within.per_agent == BTreeMap::from([("a1".to_string(), 1)]),
        "golden timestamp counts one turn for agent a1"
    );
    assert!(
        within.window_start == Some(ms(1_794_542_400_000)),
        "golden timestamp uses the erratum window start"
    );
    assert!(
        within.window_ends == Some(ms(1_794_547_800_000)),
        "golden timestamp uses the erratum window end"
    );
    let after = budget_usage(&ledger, "A", "api.example", &limits, ms(1_794_547_800_000))
        .expect("usage after window");
    assert!(
        after.used == 1,
        "unresolved golden timestamp remains charged"
    );
}

#[test]
fn budget_ts_round_trip_real_writer() {
    let (ledger, store, messages, audit) =
        fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(3, None);
    let reservation = reserve(&ledger, "a", 1_700_000_000_123, &limits);
    assert!(reservation.ok, "reservation succeeds");
    assert!(
        audit.records().is_empty(),
        "reservation writes no audit record"
    );
    assert!(messages.send_count() == 0, "reservation sends no notice");
    let rows = store.rows.lock().unwrap();
    let record = rows.first().expect("reservation record");
    assert!(
        record.fields.get("ts") == Some(&JsonValue::String("2023-11-14T22:13:20.123Z".into())),
        "writer stores the ISO-8601 timestamp"
    );
    assert!(
        !record.fields.contains_key("tsMillis"),
        "writer omits the legacy timestamp field"
    );
    drop(rows);
    let usage = budget_usage(
        &ledger,
        "p",
        "example.secondary",
        &limits,
        ms(1_700_000_000_123),
    )
    .expect("usage");
    assert!(
        usage.used == 1,
        "usage counts the newly written reservation"
    );
}

#[test]
fn budget_ts_refund_round_trip() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(3, None);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1_700_000_000_123),
    };
    let reservation = reserve_turn(&ledger, &request, &limits).expect("reserve");
    let reservation_id = reservation.reservation_id.expect("reservation id");
    assert!(
        refund_start_failure(&ledger, &request, &reservation_id).expect("refund"),
        "reservation is refunded"
    );
    let rows = store.rows.lock().unwrap();
    let refund = rows
        .iter()
        .find(|row| row.fields.get("kind") == Some(&JsonValue::String("refund".into())))
        .expect("refund record");
    assert!(
        refund.fields.get("ts") == Some(&JsonValue::String("2023-11-14T22:13:20.123Z".into())),
        "refund stores the ISO-8601 timestamp"
    );
    assert!(
        !refund.fields.contains_key("tsMillis"),
        "refund omits the legacy timestamp field"
    );
}

#[test]
fn budget_window_key_is_oldest_reservation_iso_ts() {
    let (ledger, store, _, _) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    let limits = secondary_limits(2, Some(60));
    assert!(reserve(&ledger, "a", 1_700_000_000_123, &limits).ok);
    assert!(reserve(&ledger, "b", 1_700_000_001_000, &limits).ok);

    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "b".into(),
        message_id: "m".into(),
        actor: "agent:b".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(1_700_000_001_000),
    };
    assert!(
        announce_budget_exhausted(&ledger, &req, &limits).expect("announce exhaustion"),
        "exhausted window emits a notice"
    );
    let rows = store.rows.lock().unwrap();
    let notice = rows
        .iter()
        .find(|row| row.fields.get("kind") == Some(&JsonValue::String("notice".into())))
        .expect("notice record");
    assert!(
        notice.fields.get("windowKey")
            == Some(&JsonValue::String("2023-11-14T22:13:20.123Z".into())),
        "window key is the oldest reservation's ISO timestamp"
    );
}

#[test]
fn budget_unwindowed_notice_key_is_epoch() {
    let (ledger, store, _, _) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    let limits = secondary_limits(1, None);
    assert!(reserve(&ledger, "a", 1_700_000_000_123, &limits).ok);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(1_700_000_000_123),
    };
    assert!(
        announce_budget_exhausted(&ledger, &req, &limits).expect("announce exhaustion"),
        "exhausted budget emits a notice"
    );
    let rows = store.rows.lock().unwrap();
    let notice = rows
        .iter()
        .find(|row| row.fields.get("kind") == Some(&JsonValue::String("notice".into())))
        .expect("notice record");
    assert!(
        notice.fields.get("windowKey") == Some(&JsonValue::String("epoch:0".into())),
        "unwindowed budget notice uses its epoch key"
    );
}

#[test]
fn budget_ts_form_all_six_kinds() {
    let (ledger, store, messages, _) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    let limits = secondary_limits(1, Some(60));
    reset_budget(
        &ledger,
        "p",
        "secondary",
        "human:test",
        ms(1_700_000_000_123),
    )
    .expect("write epoch");

    let first = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "first".into(),
        attempt: 1,
        now: ms(1_700_000_000_123),
    };
    let reservation = reserve_turn(&ledger, &first, &limits)
        .expect("reserve for refund")
        .reservation_id
        .expect("reservation id");
    assert!(
        refund_start_failure(&ledger, &first, &reservation).expect("write refund"),
        "refund is recorded"
    );

    let active = TurnReservationRequest {
        message_id: "active".into(),
        now: ms(1_700_000_001_000),
        ..first
    };
    assert!(
        reserve_turn(&ledger, &active, &limits)
            .expect("reserve active turn")
            .ok,
        "active reservation is admitted"
    );

    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "active".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(1_700_000_001_000),
    };
    *messages.fail_until.lock().unwrap() = 1;
    let mut transient_details = BTreeMap::new();
    transient_details.insert("reason".into(), JsonValue::String("EBUSY".into()));
    *messages.failure.lock().unwrap() = Some(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "busy".into(),
        details: transient_details,
    });
    assert!(
        !announce_budget_exhausted(&ledger, &req, &limits).expect("transient notice failure"),
        "transient message failure releases the notice claim"
    );

    *messages.fail_until.lock().unwrap() = 2;
    *messages.failure.lock().unwrap() = Some(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Forbidden,
        message: "refused".into(),
        details: BTreeMap::new(),
    });
    assert!(
        !announce_budget_exhausted(&ledger, &req, &limits).expect("final notice failure"),
        "permanent message failure finalizes the notice"
    );

    let rows = store.rows.lock().unwrap();
    for kind in [
        "reservation",
        "refund",
        "epoch",
        "notice",
        "notice_failed",
        "notice_final",
    ] {
        assert!(
            rows.iter()
                .any(|row| row.fields.get("kind") == Some(&JsonValue::String(kind.into()))),
            "budget ledger contains a {kind} record"
        );
    }
    for row in rows.iter() {
        let timestamp = row
            .fields
            .get("ts")
            .and_then(|value| match value {
                JsonValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .expect("record timestamp string");
        assert!(
            is_iso_utc_millis(timestamp),
            "record ts has ISO form: {timestamp}"
        );
        assert!(
            !row.fields.contains_key("tsMillis"),
            "record omits tsMillis"
        );
    }
}

#[test]
fn budget_project_isolation() {
    // Each project owns a separate ledger in the production state ports.
    let store = std::sync::Arc::new(MemStore::new());
    let projects = BTreeMap::from([
        ("p1".into(), store.clone()),
        ("p2".into(), std::sync::Arc::new(MemStore::new())),
    ]);
    let (ledger, store, _, _) = fixture_with_projects(
        agents(vec![binding("example.secondary")], None),
        store,
        projects,
    );
    let limits = secondary_limits(3, None);
    let request = TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "p1-turn".into(),
        attempt: 1,
        now: ms(1_700_000_000_123),
    };
    assert!(
        reserve_turn(&ledger, &request, &limits)
            .expect("reserve p1 turn")
            .ok,
        "p1 reservation is admitted"
    );
    let rows = store.rows.lock().unwrap();
    assert!(
        rows.iter()
            .any(|row| row.fields.get("projectId") == Some(&JsonValue::String("p1".into()))),
        "stored p1 reservation carries projectId"
    );
    drop(rows);

    let p1 = budget_usage(
        &ledger,
        "p1",
        "example.secondary",
        &limits,
        ms(1_700_000_000_123),
    )
    .expect("p1 usage");
    let p2 = budget_usage(
        &ledger,
        "p2",
        "example.secondary",
        &limits,
        ms(1_700_000_000_123),
    )
    .expect("p2 usage");
    assert!(p1.used == 1, "p1 usage counts its reservation");
    assert!(p2.used == 0, "p2 usage excludes the p1 reservation");

    let p2_first = TurnReservationRequest {
        project_id: "p2".into(),
        message_id: "p2-turn-1".into(),
        ..request
    };
    assert!(
        reserve_turn(&ledger, &p2_first, &limits)
            .expect("reserve first p2 turn")
            .ok,
        "first p2 reservation is admitted"
    );
    let p2_second = TurnReservationRequest {
        message_id: "p2-turn-2".into(),
        ..p2_first
    };
    assert!(
        reserve_turn(&ledger, &p2_second, &limits)
            .expect("reserve second p2 turn")
            .ok,
        "second p2 reservation is admitted"
    );

    let p1 = budget_usage(
        &ledger,
        "p1",
        "example.secondary",
        &limits,
        ms(1_700_000_000_123),
    )
    .expect("p1 usage after p2 reservations");
    let p2 = budget_usage(
        &ledger,
        "p2",
        "example.secondary",
        &limits,
        ms(1_700_000_000_123),
    )
    .expect("p2 usage after its reservations");
    assert!(p1.used == 1, "p2 reservations do not count for p1");
    assert!(p2.used == 2, "p2 usage counts its reservations");
}

#[test]
fn budget_reservation_timestamp_boundary() {
    let limits = secondary_limits(3, Some(60));
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let reservation = reserve(&ledger, "a", 253_402_300_799_999, &limits);
    assert!(reservation.ok, "maximum four-digit timestamp is accepted");
    let rows = store.rows.lock().unwrap();
    assert!(
        rows.first().and_then(|row| row.fields.get("ts"))
            == Some(&JsonValue::String("9999-12-31T23:59:59.999Z".into())),
        "maximum timestamp is stored in the four-digit form"
    );
    drop(rows);
    let usage = budget_usage(
        &ledger,
        "p",
        "example.secondary",
        &limits,
        ms(253_402_300_799_999),
    )
    .expect("usage at maximum timestamp");
    assert!(
        usage.used == 1,
        "usage counts the maximum timestamp reservation"
    );

    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let invalid = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(253_402_300_800_000),
    };
    let error = reserve_turn(&ledger, &invalid, &limits).expect_err("out-of-range timestamp");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "timestamp error is InvalidInput"
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("ts_out_of_range".into())),
        "timestamp error identifies the out-of-range reason"
    );
    assert!(
        store.rows.lock().unwrap().is_empty(),
        "invalid timestamp writes no record"
    );

    let overflow = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(18_446_744_073_709_551))
        .and_then(|time| time.checked_add(std::time::Duration::from_millis(616)));
    if let Some(now) = overflow {
        let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
        let invalid = TurnReservationRequest {
            project_id: "p".into(),
            runtime_plugin_id: "example.secondary".into(),
            agent_id: "a".into(),
            message_id: "m".into(),
            attempt: 1,
            now,
        };
        let error = reserve_turn(&ledger, &invalid, &limits).expect_err("overflow timestamp");
        assert!(
            error.code == ErrorCode::InvalidInput,
            "timestamp error is InvalidInput"
        );
        assert!(
            error.details.get("reason") == Some(&JsonValue::String("ts_out_of_range".into())),
            "timestamp error identifies the out-of-range reason"
        );
        assert!(
            store.rows.lock().unwrap().is_empty(),
            "overflow timestamp writes no record"
        );
    }
}
