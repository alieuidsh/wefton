use crate::budget_fakes;

use budget_fakes::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;
use wefton_usage::budget::{
    BudgetConfig, BudgetLimits, BudgetScope, BudgetStatus, ExhaustionRequest,
    TurnReservationRequest, announce_budget_exhausted, budget_by_channel, budget_config_for,
    budget_limits, budget_lock_timeout_seconds, budget_usage, refund_start_failure, reserve_turn,
    reset_budget, resolve_budget_runtime,
};

#[test]
fn u10_budget_lock_timeout() {
    assert_eq!(budget_lock_timeout_seconds(), 30);
}

#[test]
fn u10_budget_ambiguous_suffix() {
    let (ledger, _, _, _) = fixture(agents(
        vec![binding("alpha.shared"), binding("beta.shared")],
        None,
    ));
    let err = resolve_budget_runtime(&ledger, "p", "shared").expect_err("ambiguous");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason").and_then(|v| match v {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("budget_runtime_ambiguous")
    );
}

#[test]
fn u10_budget_oracle_epoch() {
    let limits = secondary_limits(2, None);
    let (ledger, _, messages, _) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(120_000),
    };
    assert!(announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    let epoch = reset_budget(&ledger, "p", "secondary", "human:x", ms(130_000)).expect("reset");
    assert_eq!(epoch.epoch, 1);
    assert_eq!(epoch.runtime_plugin_id, "example.secondary");
    assert_eq!(reserve(&ledger, "a", 130_001, &limits).used, 1);
    assert_eq!(messages.send_count(), 1);
}

#[test]
fn u10_budget_oracle_agent_cap() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "example.secondary".into(),
            BudgetConfig {
                max_turns: 4,
                per_agent_max_turns: Some(1),
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 1_000, &limits).ok);
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m2".into(),
        attempt: 1,
        now: ms(1_001),
    };
    let denied = reserve_turn(&ledger, &request, &limits).expect("reserve");
    assert!(!denied.ok);
    assert_eq!(denied.scope, Some(BudgetScope::Agent));
    let usage = budget_usage(&ledger, "p", "example.secondary", &limits, ms(1_001)).expect("usage");
    assert_eq!(usage.per_agent, BTreeMap::from([("a".into(), 1)]));
}

#[test]
fn u10_budget_oracle_route() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "api.pi".into(),
            BudgetConfig {
                max_turns: 1,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let (ledger, _, _, _) = fixture(agents(vec![binding("api.pi")], None));
    assert_eq!(
        resolve_budget_runtime(&ledger, "p", "api.pi").expect("resolve"),
        "api.pi"
    );
    assert!(
        reserve_turn(
            &ledger,
            &TurnReservationRequest {
                project_id: "p".into(),
                runtime_plugin_id: "api.pi".into(),
                agent_id: "a".into(),
                message_id: "m".into(),
                attempt: 1,
                now: ms(1),
            },
            &limits,
        )
        .expect("reserve")
        .ok
    );
    let usage = budget_usage(&ledger, "p", "api.pi", &limits, ms(2)).expect("usage");
    assert_eq!(usage.channel.as_deref(), Some("api"));
}

#[test]
fn u10_budget_oracle_concurrent() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "secondary".into(),
            BudgetConfig {
                max_turns: 3,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let ledger = Arc::new(ledger);
    let handles: Vec<_> = (0..6)
        .map(|i| {
            let ledger = Arc::clone(&ledger);
            let limits = limits.clone();
            std::thread::spawn(move || {
                reserve_turn(
                    &ledger,
                    &TurnReservationRequest {
                        project_id: "p".into(),
                        runtime_plugin_id: "example.secondary".into(),
                        agent_id: format!("agent-{i}"),
                        message_id: format!("m-{i}"),
                        attempt: 1,
                        now: ms(1),
                    },
                    &limits,
                )
                .expect("reserve")
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("join"))
        .collect();
    assert_eq!(results.iter().filter(|r| r.ok).count(), 3);
    let usage =
        budget_usage(ledger.as_ref(), "p", "example.secondary", &limits, ms(2)).expect("usage");
    assert_eq!(usage.used, 3);
}

#[test]
fn u10_budget_oracle_window() {
    let limits = secondary_limits(2, Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    assert!(reserve(&ledger, "b", 120_000, &limits).ok);
    let denied = reserve(&ledger, "c", 120_000, &limits);
    assert!(!denied.ok);
    assert_eq!(denied.used, 2);
    assert_eq!(denied.max, Some(2));
    assert_eq!(denied.window_start, Some(ms(60_000)));
    assert_eq!(denied.window_ends, Some(ms(180_000)));
    assert_eq!(denied.scope, Some(BudgetScope::Runtime));
    let usage =
        budget_usage(&ledger, "p", "example.secondary", &limits, ms(120_000)).expect("usage");
    assert_eq!(usage.window_ends, Some(ms(180_000)));
    let expired = reserve(&ledger, "d", 180_001, &limits);
    assert!(!expired.ok);
    assert_eq!(expired.used, 2);
    assert_eq!(expired.scope, Some(BudgetScope::Runtime));
}

#[test]
fn u10_budget_oracle_notice_retry() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "example.secondary".into(),
            BudgetConfig {
                max_turns: 1,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let (ledger, _, messages, audit) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    *messages.fail_until.lock().unwrap() = 1;
    let mut details = BTreeMap::new();
    details.insert("reason".into(), JsonValue::String("EBUSY".into()));
    *messages.failure.lock().unwrap() = Some(WeftonError {
        code: ErrorCode::IoError,
        message: "busy".into(),
        details,
    });
    let _ = reserve(&ledger, "a", 120_000, &limits);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(120_000),
    };
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert_eq!(messages.send_count(), 2);
    assert_eq!(
        audit
            .records()
            .iter()
            .filter(|r| r.action == "budget.exhausted")
            .count(),
        1
    );
}

#[test]
fn u10_budget_oracle_notice_leader_retry() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "example.secondary".into(),
            BudgetConfig {
                max_turns: 1,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let agents = agents(vec![binding("example.secondary")], Some("leader".into()));
    *agents.leader_fail_until.lock().unwrap() = 1;
    *agents.leader_failure.lock().unwrap() = Some(WeftonError {
        code: ErrorCode::IoError,
        message: "leader_unavailable".into(),
        details: BTreeMap::new(),
    });
    let (ledger, _, messages, _) = fixture(agents);
    let _ = reserve(&ledger, "a", 120_000, &limits);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(120_000),
    };
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert_eq!(messages.send_count(), 1);
}

#[test]
fn u10_budget_oracle_notice_refusal() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "example.secondary".into(),
            BudgetConfig {
                max_turns: 1,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let (ledger, _, messages, audit) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    *messages.fail_until.lock().unwrap() = 1;
    *messages.failure.lock().unwrap() = Some(WeftonError {
        code: ErrorCode::Forbidden,
        message: "refused".into(),
        details: BTreeMap::new(),
    });
    let _ = reserve(&ledger, "a", 120_000, &limits);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(120_000),
    };
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert_eq!(messages.send_count(), 1);
    let records = audit.records();
    let failure = records
        .iter()
        .find(|r| r.action == "budget.notice_failed")
        .unwrap();
    assert_eq!(
        audit_field_str(&failure.data, "reason").as_deref(),
        Some("FORBIDDEN")
    );
    assert_eq!(
        audit
            .records()
            .iter()
            .filter(|r| r.action == "budget.notice_failed")
            .count(),
        1
    );
}

#[test]
fn u10_budget_oracle_default() {
    let policy = JsonValue::Object(BTreeMap::from([(
        "limits".into(),
        JsonValue::Object(BTreeMap::from([(
            "budget".into(),
            JsonValue::Object(BTreeMap::from([(
                "default".into(),
                JsonValue::Object(BTreeMap::from([(
                    "max_turns".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                )])),
            )])),
        )])),
    )]));
    let limits = budget_limits(&policy);
    assert_eq!(limits.default.as_ref().map(|d| d.max_turns), Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(
        reserve(&ledger, "a", 1, &limits).ok,
        "default budget admits example.secondary"
    );
    assert_eq!(
        budget_config_for(&limits, "example.secondary")
            .map(|c| c.max_turns)
            .unwrap(),
        1
    );
}

#[test]
fn u10_budget_oracle_refund() {
    let limits = secondary_limits(3, None);
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let reservation = reserve(&ledger, "a", 1, &limits);
    let rid = reservation.reservation_id.expect("id");
    let req = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1),
    };
    assert!(refund_start_failure(&ledger, &req, &rid).unwrap());
    assert!(!refund_start_failure(&ledger, &req, &rid).unwrap());
    let usage = budget_usage(&ledger, "p", "example.secondary", &limits, ms(2)).unwrap();
    assert_eq!(usage.used, 0);
}

#[test]
fn u10_budget_oracle_refund_identity() {
    let limits = secondary_limits(3, None);
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let base = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "old-message".into(),
        attempt: 0,
        now: ms(1),
    };
    let prior = reserve_turn(&ledger, &base, &limits).unwrap();
    let failed = reserve_turn(
        &ledger,
        &TurnReservationRequest {
            message_id: "new-message".into(),
            attempt: 1,
            ..base.clone()
        },
        &limits,
    )
    .unwrap();
    let refund_req = TurnReservationRequest {
        message_id: "old-message".into(),
        attempt: 1,
        ..base
    };
    assert!(
        !refund_start_failure(
            &ledger,
            &refund_req,
            failed.reservation_id.as_ref().unwrap()
        )
        .unwrap()
    );
    let usage = budget_usage(&ledger, "p", "example.secondary", &limits, ms(2)).unwrap();
    assert_eq!(usage.used, 2);
    assert!(prior.reservation_id.is_some());
}

#[test]
fn u10_budget_oracle_channel_groups() {
    let mut status = BTreeMap::new();
    status.insert(
        "runtime.a".into(),
        BudgetStatus {
            channel: Some("api".into()),
            used: 1,
            max: Some(5),
            remaining: Some(4),
            window_start: None,
            window_ends: None,
            per_agent: BTreeMap::new(),
            held_messages: Vec::new(),
        },
    );
    status.insert(
        "runtime.b".into(),
        BudgetStatus {
            channel: None,
            used: 0,
            max: Some(3),
            remaining: Some(3),
            window_start: None,
            window_ends: None,
            per_agent: BTreeMap::new(),
            held_messages: Vec::new(),
        },
    );
    status.insert(
        "runtime.c".into(),
        BudgetStatus {
            channel: None,
            used: 0,
            max: Some(2),
            remaining: Some(2),
            window_start: None,
            window_ends: None,
            per_agent: BTreeMap::new(),
            held_messages: Vec::new(),
        },
    );
    let groups = budget_by_channel(&status);
    assert_eq!(groups.get("api").map(|g| g.used), Some(1));
    assert_eq!(groups.get("api").map(|g| g.max), Some(5));
    assert_eq!(groups.get("unknown").map(|g| g.used), Some(0));
    assert_eq!(groups.get("unknown").map(|g| g.max), Some(5));
    let mut unknown = groups.get("unknown").map(|g| g.runtimes.clone()).unwrap();
    unknown.sort();
    assert_eq!(
        unknown,
        vec!["runtime.b".to_string(), "runtime.c".to_string()]
    );
}

#[test]
fn u10_budget_reset_short_epoch_audit() {
    let (ledger, _, _, audit) = fixture(agents(vec![binding("example.secondary")], None));
    let epoch = reset_budget(&ledger, "p", "secondary", "human:alice", ms(1)).expect("reset");
    assert_eq!(epoch.runtime_plugin_id, "example.secondary");
    assert_eq!(epoch.epoch, 1);
    let records = audit.records();
    let reset = records
        .iter()
        .find(|r| r.action == "budget.reset")
        .expect("budget.reset audit");
    assert_eq!(reset.actor, "human:alice");
    assert_eq!(
        audit_field_str(&reset.data, "runtimePluginId").as_deref(),
        Some("example.secondary")
    );
    assert_eq!(
        match &reset.data {
            JsonValue::Object(map) => map.get("epoch").and_then(|v| match v {
                JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
                _ => None,
            }),
            _ => None,
        },
        Some(1)
    );
}

#[test]
fn edge_budget_config_alias() {
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "secondary".into(),
            BudgetConfig {
                max_turns: 1,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    };
    let config = budget_config_for(&limits, "example.secondary");
    assert_eq!(config.map(|c| c.max_turns), Some(1));
}

#[test]
fn edge_budget_reserve_at_cap() {
    let limits = secondary_limits(2, Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    assert!(reserve(&ledger, "b", 120_000, &limits).ok);
    let denied = reserve(&ledger, "c", 120_000, &limits);
    assert!(!denied.ok);
    assert_eq!(denied.used, 2);
    assert_eq!(denied.max, Some(2));
    assert_eq!(denied.scope, Some(BudgetScope::Runtime));
}

#[test]
fn edge_budget_reset_agent_refused() {
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let err = reset_budget(&ledger, "p", "secondary", "agent:a", ms(1)).expect_err("human");
    assert_eq!(err.code, ErrorCode::Forbidden);
}

#[test]
fn edge_budget_max_turns_valid() {
    let limits = secondary_limits(3, Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    assert!(reserve(&ledger, "b", 120_000, &limits).ok);
    let third = reserve(&ledger, "c", 120_000, &limits);
    assert!(third.ok);
    assert_eq!(third.used, 3);
}

#[test]
fn edge_resolve_unambiguous_control() {
    let (ledger, _, _, _) = fixture(agents(
        vec![binding("alpha.shared"), binding("beta.shared")],
        None,
    ));
    assert_eq!(
        resolve_budget_runtime(&ledger, "p", "alpha.shared").unwrap(),
        "alpha.shared"
    );
}

#[test]
fn notice_usage_retry_releases_claim() {
    let limits = secondary_limits(1, None);
    let (ledger, store, messages, _) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    *store.fail_list_at.lock().unwrap() = Some(2);
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(1),
    };
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert_eq!(messages.send_count(), 1);
}

#[test]
fn notice_unsupported_is_final() {
    let limits = secondary_limits(1, None);
    let (ledger, _, messages, audit) = fixture(agents(
        vec![binding("example.secondary")],
        Some("leader".into()),
    ));
    *messages.fail_until.lock().unwrap() = 1;
    *messages.failure.lock().unwrap() = Some(err_unsupported());
    let req = ExhaustionRequest {
        project_id: "p".into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        actor: "agent:a".into(),
        scope: BudgetScope::Runtime,
        used: None,
        max: None,
        now: ms(1),
    };
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert!(!announce_budget_exhausted(&ledger, &req, &limits).unwrap());
    assert_eq!(messages.send_count(), 1);
    assert_eq!(
        audit
            .records()
            .iter()
            .filter(|r| r.action == "budget.notice_failed")
            .count(),
        1
    );
}

#[test]
fn invalid_project_lock_path() {
    let limits = secondary_limits(1, None);
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    for project in ["", "a/b", "a\\b", "a..b"] {
        let err = budget_usage(&ledger, project, "example.secondary", &limits, ms(1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn epoch_max_and_overflow() {
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let record = |epoch| StoredRecord {
        id: format!("epoch-{epoch}"),
        version: 1,
        fields: BTreeMap::from([
            ("projectId".into(), JsonValue::String("p".into())),
            ("kind".into(), JsonValue::String("epoch".into())),
            (
                "runtimePluginId".into(),
                JsonValue::String("example.secondary".into()),
            ),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            ),
        ]),
    };
    store.rows.lock().unwrap().extend([record(5), record(2)]);
    assert_eq!(
        reset_budget(&ledger, "p", "secondary", "human:a", ms(1))
            .unwrap()
            .epoch,
        6
    );
    store.rows.lock().unwrap().push(record(u64::MAX));
    assert_eq!(
        reset_budget(&ledger, "p", "secondary", "human:a", ms(1))
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_budget_above_cap() {
    let limits = secondary_limits(2, Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    assert!(reserve(&ledger, "b", 120_000, &limits).ok);
    let _ = reserve(&ledger, "c", 120_000, &limits);
    let denied = reserve(&ledger, "d", 120_000, &limits);
    assert!(!denied.ok);
    assert_eq!(denied.used, 2);
    assert_eq!(denied.max, Some(2));
    assert_eq!(denied.scope, Some(BudgetScope::Runtime));
}

#[test]
fn edge_budget_above_cap_control() {
    let limits = secondary_limits(4, Some(1));
    let (ledger, _, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    assert!(reserve(&ledger, "a", 120_000, &limits).ok);
    assert!(reserve(&ledger, "b", 120_000, &limits).ok);
    let _ = reserve(&ledger, "c", 120_000, &limits);
    let admitted = reserve(&ledger, "d", 120_000, &limits);
    assert!(admitted.ok);
    assert_eq!(admitted.used, 4);
    assert_eq!(admitted.max, Some(4));
    assert_eq!(admitted.scope, None);
}

#[test]
fn checked_budget_policy_distinguishes_absence_from_invalid_values() {
    use wefton_usage::budget::checked_budget_limits;
    let obj = |items: Vec<(&str, JsonValue)>| {
        JsonValue::Object(items.into_iter().map(|(k, v)| (k.into(), v)).collect())
    };
    let n = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    let invalid = |policy: JsonValue, field: &str| {
        let error = checked_budget_limits(&policy).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("budget_policy_invalid".into()))
        );
        assert_eq!(
            error.details.get("field"),
            Some(&JsonValue::String(field.into()))
        );
    };
    let absent = checked_budget_limits(&obj(vec![])).unwrap();
    assert!(absent.default.is_none());
    assert!(absent.runtimes.is_empty());
    let (ledger, store, _, _) = fixture(agents(vec![binding("example.secondary")], None));
    let first = reserve(&ledger, "a", 1_794_873_600_000, &absent);
    let replay = reserve(&ledger, "a", 1_794_873_601_000, &absent);
    assert!(first.ok);
    assert!(
        first
            .reservation_id
            .as_ref()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(first.reservation_id, replay.reservation_id);
    assert_eq!(store.rows.lock().unwrap().len(), 1);
    invalid(JsonValue::Null, "policy");
    invalid(obj(vec![("limits", JsonValue::Bool(false))]), "limits");
    invalid(obj(vec![("budget", JsonValue::Null)]), "budget");
    invalid(
        obj(vec![(
            "budget",
            obj(vec![("runtimes", JsonValue::Bool(false))]),
        )]),
        "budget.runtimes",
    );
    invalid(
        obj(vec![(
            "budget",
            obj(vec![("on_exceed", JsonValue::String("allow".into()))]),
        )]),
        "budget.on_exceed",
    );
    invalid(
        obj(vec![("budget", obj(vec![("unexpected", n(1))]))]),
        "budget.unexpected",
    );
    for value in [
        JsonValue::Null,
        JsonValue::Bool(true),
        n(0),
        n(1_u64 << 53),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Number(JsonNumber::Float(1.5)),
        JsonValue::Number(JsonNumber::Float(f64::NAN)),
    ] {
        invalid(
            obj(vec![(
                "budget",
                obj(vec![("default", obj(vec![("max_turns", value)]))]),
            )]),
            "budget.default.max_turns",
        );
    }
    invalid(
        obj(vec![("budget", obj(vec![("default", obj(vec![]))]))]),
        "budget.default.max_turns",
    );
    invalid(
        obj(vec![(
            "budget",
            obj(vec![(
                "default",
                obj(vec![
                    ("max_turns", n(2)),
                    ("per_agent_max_turns", JsonValue::Null),
                ]),
            )]),
        )]),
        "budget.default.per_agent_max_turns",
    );
    invalid(
        obj(vec![(
            "budget",
            obj(vec![(
                "runtimes",
                obj(vec![("bad..runtime", obj(vec![("max_turns", n(2))]))]),
            )]),
        )]),
        "budget.runtimes.<runtime>",
    );
    let valid = obj(vec![(
        "limits",
        obj(vec![(
            "budget",
            obj(vec![
                (
                    "default",
                    obj(vec![
                        ("max_turns", JsonValue::Number(JsonNumber::Float(2.0))),
                        ("window_minutes", JsonValue::Null),
                    ]),
                ),
                (
                    "runtimes",
                    obj(vec![(
                        "openai.codex",
                        obj(vec![
                            ("max_turns", n((1_u64 << 53) - 1)),
                            ("per_agent_max_turns", n(1)),
                        ]),
                    )]),
                ),
            ]),
        )]),
    )]);
    let limits = checked_budget_limits(&valid).unwrap();
    assert_eq!(limits.default.unwrap().max_turns, 2);
    assert_eq!(limits.runtimes["openai.codex"].max_turns, (1_u64 << 53) - 1);
    assert_eq!(limits.runtimes["openai.codex"].per_agent_max_turns, Some(1));
    assert_eq!(limits.runtimes["openai.codex"].window_minutes, None);
}
