use crate::budget_fakes;

use budget_fakes::*;
use std::collections::BTreeMap;
use wefton_usage::budget::{
    BudgetStatus, TurnReservationRequest, budget_usage, refund_start_failure, reset_budget,
};

#[test]
fn unresolved_charge_survives_expiry_and_reset_until_refund() {
    let (ledger, _store, messages, audit) =
        fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, Some(60));
    let reservation = reserve(&ledger, "a", 1_794_614_400_000, &limits);
    let id = reservation.reservation_id.expect("reservation id");
    assert_eq!(reservation.used, 1);
    let expected = BudgetStatus {
        channel: None,
        used: 1,
        max: Some(2),
        remaining: Some(1),
        window_start: Some(ms(1_794_618_000_000)),
        window_ends: None,
        per_agent: BTreeMap::from([("a".into(), 1)]),
        held_messages: Vec::new(),
    };
    let late = ms(1_794_621_600_000);
    assert!(
        budget_usage(&ledger, "p", "example.secondary", &limits, late).unwrap() == expected,
        "expired unresolved usage"
    );
    let epoch = reset_budget(
        &ledger,
        "p",
        "example.secondary",
        "human:x",
        ms(1_794_619_800_000),
    )
    .unwrap();
    assert_eq!(epoch.epoch, 1);
    assert!(
        budget_usage(&ledger, "p", "example.secondary", &limits, late).unwrap() == expected,
        "reset unresolved usage"
    );
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: late,
    };
    assert!(refund_start_failure(&ledger, &request, &id).unwrap());
    assert!(!refund_start_failure(&ledger, &request, &id).unwrap());
    let cleared = BudgetStatus {
        used: 0,
        remaining: Some(2),
        per_agent: BTreeMap::new(),
        ..expected
    };
    assert!(
        budget_usage(&ledger, "p", "example.secondary", &limits, late).unwrap() == cleared,
        "refunded old epoch usage"
    );
    assert_eq!(messages.send_count(), 0);
    let _ = audit.records();
    assert_eq!(
        audit_field_str(&wefton_foundation::core_error::JsonValue::Null, "kind"),
        None
    );
}

#[test]
fn duplicate_full_key_is_integrity_failure_without_append() {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;
    use wefton_usage::budget::reserve_turn;

    let (ledger, store, _, _) = fixture(agents(vec![binding("runtime.r")], None));
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String("reservation".into())),
        ("id".into(), JsonValue::String("legacy-r0".into())),
        (
            "ts".into(),
            JsonValue::String("2026-11-14T00:00:00.000Z".into()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String("runtime.r".into()),
        ),
        ("agentId".into(), JsonValue::String("a1".into())),
        ("messageId".into(), JsonValue::String("m1".into())),
        ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        ("projectId".into(), JsonValue::String("p1".into())),
    ]);
    let first = StoredRecord {
        id: "wrapper-1".into(),
        version: 1,
        fields,
    };
    let mut second = first.clone();
    second.id = "wrapper-2".into();
    second
        .fields
        .insert("id".into(), JsonValue::String("legacy-r1".into()));
    let expected = vec![first, second];
    *store.rows.lock().unwrap() = expected.clone();
    let request = TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 0,
        now: ms(1_794_614_400_000),
    };
    let mut limits = secondary_limits(2, None);
    limits.default = limits.runtimes.get("secondary").cloned();
    let error = reserve_turn(&ledger, &request, &limits).expect_err("duplicate key");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(
        error.message == "invalid budget reservation history",
        "duplicate-key message"
    );
    assert!(error.details == BTreeMap::new(), "duplicate-key details");
    assert!(
        *store.rows.lock().unwrap() == expected,
        "duplicate-key records unchanged"
    );
}

fn refund_fixture(refund_agent: &str) -> BudgetStatus {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;

    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String("reservation".into())),
        ("id".into(), JsonValue::String("legacy-r0".into())),
        (
            "ts".into(),
            JsonValue::String("2026-11-14T00:00:00.000Z".into()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String("example.secondary".into()),
        ),
        ("agentId".into(), JsonValue::String("a1".into())),
        ("messageId".into(), JsonValue::String("m1".into())),
        ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        ("projectId".into(), JsonValue::String("p".into())),
    ]);
    let mut refund_fields = fields.clone();
    refund_fields.remove("id");
    refund_fields.insert("kind".into(), JsonValue::String("refund".into()));
    refund_fields.insert(
        "reservationId".into(),
        JsonValue::String("legacy-r0".into()),
    );
    refund_fields.insert("agentId".into(), JsonValue::String(refund_agent.into()));
    *store.rows.lock().unwrap() = vec![
        StoredRecord {
            id: "row-1".into(),
            version: 1,
            fields,
        },
        StoredRecord {
            id: "row-2".into(),
            version: 1,
            fields: refund_fields,
        },
    ];
    budget_usage(
        &ledger,
        "p",
        "example.secondary",
        &secondary_limits(2, None),
        ms(1_794_614_401_000),
    )
    .unwrap()
}

#[test]
fn matching_refund_excludes_reservation() {
    let actual = refund_fixture("a1");
    let expected = BudgetStatus {
        channel: None,
        used: 0,
        max: Some(2),
        remaining: Some(2),
        window_start: None,
        window_ends: None,
        per_agent: BTreeMap::new(),
        held_messages: Vec::new(),
    };
    assert!(actual == expected, "matching refund usage");
}

#[test]
fn wrong_agent_refund_keeps_reservation() {
    let actual = refund_fixture("a2");
    let expected = BudgetStatus {
        channel: None,
        used: 1,
        max: Some(2),
        remaining: Some(1),
        window_start: None,
        window_ends: None,
        per_agent: BTreeMap::from([("a1".into(), 1)]),
        held_messages: Vec::new(),
    };
    assert!(actual == expected, "wrong-agent refund usage");
}

#[test]
fn same_key_replays_after_reset_without_new_row() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    let first = reserve(&ledger, "a", 120_000, &limits);
    let before = store.rows.lock().unwrap().clone();
    let epoch = reset_budget(&ledger, "p", "example.secondary", "human:x", ms(130_000)).unwrap();
    assert_eq!(epoch.epoch, 1);
    let replay = reserve(&ledger, "a", 130_001, &limits);
    assert!(replay.ok);
    assert_eq!(replay.reservation_id, first.reservation_id);
    assert_eq!(replay.used, 1);
    let rows = store.rows.lock().unwrap();
    assert_eq!(rows.len(), before.len() + 1);
    assert!(
        rows[0] == before[0],
        "original reservation remains unchanged"
    );
}

#[test]
fn unlimited_reservation_counts_when_cap_is_enabled() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;
    use wefton_usage::budget::{BudgetLimits, BudgetOnExceed, TurnReservation, reserve_turn};

    let (ledger, store, messages, _) = fixture(agents(vec![binding("runtime.r")], None));
    let mut request = TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 0,
        now: ms(1_794_614_400_000),
    };
    let unlimited = BudgetLimits {
        runtimes: BTreeMap::new(),
        default: None,
        on_exceed: BudgetOnExceed::Hold,
    };
    let first = reserve_turn(&ledger, &request, &unlimited).unwrap();
    let id = first.reservation_id.clone().expect("reservation id");
    assert!(!id.is_empty());
    let expected = TurnReservation {
        ok: true,
        reservation_id: Some(id.clone()),
        used: 1,
        max: None,
        window_start: None,
        window_ends: None,
        scope: None,
    };
    assert_eq!(first, expected);
    let rows = store.rows.lock().unwrap().clone();
    let wrapper_id = rows[0].id.clone();
    assert_eq!(wrapper_id, id);
    let row = StoredRecord {
        id: wrapper_id,
        version: 1,
        fields: BTreeMap::from([
            ("kind".into(), JsonValue::String("reservation".into())),
            (
                "ts".into(),
                JsonValue::String("2026-11-14T00:00:00.000Z".into()),
            ),
            (
                "runtimePluginId".into(),
                JsonValue::String("runtime.r".into()),
            ),
            ("agentId".into(), JsonValue::String("a1".into())),
            ("messageId".into(), JsonValue::String("m1".into())),
            ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("projectId".into(), JsonValue::String("p1".into())),
        ]),
    };
    assert!(
        rows == vec![row.clone()],
        "complete unlimited reservation row"
    );
    request.now = ms(1_794_614_401_000);
    assert_eq!(
        reserve_turn(&ledger, &request, &unlimited).unwrap(),
        expected
    );
    let mut capped = secondary_limits(2, Some(60));
    capped.default = capped.runtimes.get("secondary").cloned();
    let replay = TurnReservation {
        max: Some(2),
        window_start: Some(ms(1_794_610_801_000)),
        window_ends: Some(ms(1_794_618_000_000)),
        ..expected
    };
    assert_eq!(reserve_turn(&ledger, &request, &capped).unwrap(), replay);
    assert!(
        *store.rows.lock().unwrap() == vec![row],
        "replays preserve the complete original row"
    );
    assert_eq!(messages.send_count(), 0);
}

#[test]
fn malformed_legacy_reservations_fail_without_append() {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_usage::budget::reserve_turn;

    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1_794_614_400_000),
    };
    let reservation_id = reserve_turn(&ledger, &request, &limits)
        .unwrap()
        .reservation_id
        .expect("reservation id");
    let original = store.rows.lock().unwrap()[0].clone();
    for (field, value) in [
        ("ts", Some(JsonValue::String("bad".into()))),
        ("epoch", None),
        (
            "attempt",
            Some(JsonValue::Number(JsonNumber::Unsigned(4_294_967_296))),
        ),
    ] {
        let mut invalid = original.clone();
        if let Some(value) = value {
            invalid.fields.insert(field.into(), value);
        } else {
            invalid.fields.remove(field);
        }
        *store.rows.lock().unwrap() = vec![invalid.clone()];
        let error = reserve_turn(&ledger, &request, &limits).expect_err("invalid history");
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(
            error.message == "invalid budget reservation history",
            "history error message"
        );
        assert!(error.details == BTreeMap::new(), "history error details");
        let refund_error = refund_start_failure(&ledger, &request, &reservation_id)
            .expect_err("invalid refund history");
        assert_eq!(refund_error.code, ErrorCode::IntegrityFailure);
        assert!(
            refund_error.message == "invalid budget reservation history",
            "refund error message"
        );
        assert!(
            refund_error.details == BTreeMap::new(),
            "refund error details"
        );
        assert!(
            *store.rows.lock().unwrap() == vec![invalid],
            "invalid row unchanged"
        );
    }
}

#[test]
fn maximum_attempt_replays_without_a_second_charge() {
    use wefton_usage::budget::{TurnReservation, reserve_turn};

    let (ledger, store, messages, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: u32::MAX,
        now: ms(1_794_614_400_000),
    };
    let initial = reserve_turn(&ledger, &request, &limits).unwrap();
    let id = initial.reservation_id.clone().expect("reservation id");
    assert!(!id.is_empty());
    let expected = TurnReservation {
        ok: true,
        reservation_id: Some(id),
        used: 1,
        max: Some(2),
        window_start: None,
        window_ends: None,
        scope: None,
    };
    assert_eq!(initial, expected);
    let before = store.rows.lock().unwrap().clone();
    assert_eq!(reserve_turn(&ledger, &request, &limits).unwrap(), expected);
    assert!(
        *store.rows.lock().unwrap() == before,
        "maximum attempt replay preserves rows"
    );
    assert_eq!(messages.send_count(), 0);
}

fn usage_with_agent(agent: &str) -> BudgetStatus {
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    reserve(&ledger, agent, 1_000, &secondary_limits(2, None));
    budget_usage(
        &ledger,
        "p",
        "example.secondary",
        &secondary_limits(2, None),
        ms(1_000),
    )
    .unwrap()
}

fn expected_usage(agent: &str) -> BudgetStatus {
    BudgetStatus {
        channel: None,
        used: 1,
        max: Some(2),
        remaining: Some(1),
        window_start: None,
        window_ends: None,
        per_agent: BTreeMap::from([(agent.into(), 1)]),
        held_messages: Vec::new(),
    }
}

#[test]
fn usage_whitespace_agent_is_counted() {
    assert!(
        usage_with_agent(" ") == expected_usage(" "),
        "whitespace agent usage"
    );
}

#[test]
fn usage_non_ascii_agent_is_counted() {
    assert!(
        usage_with_agent("é") == expected_usage("é"),
        "non-ASCII agent usage"
    );
}

#[test]
fn usage_valid_row_is_counted() {
    assert!(
        usage_with_agent("a") == expected_usage("a"),
        "valid reservation usage"
    );
}

fn usage_with_invalid_row(case: u8) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    reserve(&ledger, "a", 1_000, &limits);
    {
        let mut rows = store.rows.lock().unwrap();
        match case {
            0 => {
                rows[0].fields.remove("epoch");
            }
            1 => {
                rows[0].fields.insert("attempt".into(), JsonValue::Null);
            }
            2 => {
                let mut duplicate = rows[0].clone();
                duplicate.id = "other".into();
                rows.push(duplicate);
            }
            _ => {
                rows[0].fields.insert(
                    "attempt".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(-1)),
                );
            }
        }
    }
    budget_usage(&ledger, "p", "example.secondary", &limits, ms(1_000))
        .expect_err("invalid history")
}

fn is_history_error(error: &wefton_foundation::core_error::WeftonError) -> bool {
    error.code == wefton_foundation::core_error::ErrorCode::IntegrityFailure
        && error.message == "invalid budget reservation history"
        && error.details == BTreeMap::new()
}

#[test]
fn usage_missing_epoch_is_integrity_failure() {
    assert!(
        is_history_error(&usage_with_invalid_row(0)),
        "missing epoch error"
    );
}

#[test]
fn usage_wrong_attempt_type_is_integrity_failure() {
    assert!(
        is_history_error(&usage_with_invalid_row(1)),
        "wrong attempt type error"
    );
}

#[test]
fn usage_duplicate_row_is_integrity_failure() {
    assert!(
        is_history_error(&usage_with_invalid_row(2)),
        "duplicate reservation error"
    );
}

#[test]
fn usage_store_failure_propagates() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    *store.fail_list_at.lock().unwrap() = Some(1);
    let error = budget_usage(
        &ledger,
        "p",
        "example.secondary",
        &secondary_limits(2, None),
        ms(1_000),
    )
    .expect_err("store failure");
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::IoError
            && error.message == "busy"
            && error.details == BTreeMap::new(),
        "store error"
    );
}

fn reserve_with_message(message: &str, attempt: u32) -> wefton_usage::budget::TurnReservation {
    use wefton_usage::budget::reserve_turn;
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: message.into(),
        attempt,
        now: ms(1_000),
    };
    reserve_turn(&ledger, &request, &secondary_limits(2, None)).unwrap()
}

fn valid_first_reservation(result: &wefton_usage::budget::TurnReservation) -> bool {
    result.ok
        && result
            .reservation_id
            .as_ref()
            .is_some_and(|id| !id.is_empty())
        && result.used == 1
        && result.max == Some(2)
        && result.window_start.is_none()
        && result.window_ends.is_none()
        && result.scope.is_none()
}

#[test]
fn reserve_zero_attempt_is_counted() {
    assert!(
        valid_first_reservation(&reserve_with_message("m", 0)),
        "zero attempt reservation"
    );
}

#[test]
fn reserve_unknown_message_is_fresh() {
    assert!(
        valid_first_reservation(&reserve_with_message("unknown", 1)),
        "fresh message reservation"
    );
}

#[test]
fn reserve_non_ascii_message_is_counted() {
    assert!(
        valid_first_reservation(&reserve_with_message("é", 1)),
        "non-ASCII message reservation"
    );
}

#[test]
fn reserve_valid_key_is_counted() {
    assert!(
        valid_first_reservation(&reserve_with_message("m", 1)),
        "valid reservation"
    );
}

#[test]
fn reserve_store_failure_propagates() {
    use wefton_usage::budget::reserve_turn;
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    *store.fail_list_at.lock().unwrap() = Some(1);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1_000),
    };
    let error =
        reserve_turn(&ledger, &request, &secondary_limits(2, None)).expect_err("store failure");
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::IoError
            && error.message == "busy"
            && error.details == BTreeMap::new(),
        "store error"
    );
}

#[test]
fn usage_negative_attempt_is_integrity_failure() {
    assert!(
        is_history_error(&usage_with_invalid_row(3)),
        "negative attempt error"
    );
}

#[test]
fn usage_unknown_refund_id_keeps_charge() {
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    reserve(&ledger, "a", 1_000, &limits);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1_000),
    };
    assert!(!refund_start_failure(&ledger, &request, "unknown").unwrap());
    assert!(
        budget_usage(&ledger, "p", "example.secondary", &limits, ms(1_000)).unwrap()
            == expected_usage("a"),
        "unknown refund retains usage"
    );
}

#[test]
fn unrelated_refund_does_not_block_matching_one_time_refund() {
    use wefton_foundation::core_error::JsonValue;

    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let limits = secondary_limits(2, None);
    let id = reserve(&ledger, "a", 1_794_614_400_000, &limits)
        .reservation_id
        .unwrap();
    let mut forged = store.rows.lock().unwrap()[0].clone();
    forged.id = "unrelated-refund".into();
    forged.fields.remove("id");
    forged
        .fields
        .insert("kind".into(), JsonValue::String("refund".into()));
    forged
        .fields
        .insert("reservationId".into(), JsonValue::String(id.clone()));
    forged
        .fields
        .insert("agentId".into(), JsonValue::String("other".into()));
    store.rows.lock().unwrap().push(forged);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1_794_614_401_000),
    };
    assert_eq!(
        budget_usage(&ledger, "p", "example.secondary", &limits, request.now)
            .unwrap()
            .used,
        1
    );
    assert!(refund_start_failure(&ledger, &request, &id).unwrap());
    assert!(!refund_start_failure(&ledger, &request, &id).unwrap());
    assert_eq!(
        budget_usage(&ledger, "p", "example.secondary", &limits, request.now)
            .unwrap()
            .used,
        0
    );
}
