use super::*;
use crate::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditVerification, AuditVerifyOptions,
};
use crate::store::{AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord};
use crate::store::{LockOptions, VersionedPatch};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wefton_foundation::redact::held_value_registry;

mod clearing;
mod fake_ports;
mod faults;

pub(crate) use fake_ports::FakeState;
#[cfg(windows)]
pub(crate) use fake_ports::io_error;
use fake_ports::{FixtureValue, PublicRelayFn, PublicValidateFn};

pub(crate) fn event(key: &str) -> SanitizedAuditEvent {
    super::super::sanitize_audit_event(
        "human",
        "task.report",
        &JsonValue::String("tasks/t1".into()),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String(key.into()),
        )])),
        &held_value_registry(),
    )
    .fixture()
}

pub(crate) fn malformed_event(value: &JsonValue) -> SanitizedAuditEvent {
    SanitizedAuditEvent {
        event: wefton_foundation::redact::redact_for_sink(
            wefton_foundation::redact::RedactionDestination::Audit,
            value,
            &held_value_registry(),
        ),
    }
}

pub(crate) fn pending_row(keys: &[&str], ordinal: usize, after_seq: u64) -> StoredRecord {
    let key = keys[ordinal];
    StoredRecord {
        id: key.into(),
        version: 1,
        fields: BTreeMap::from([
            ("key".into(), JsonValue::String(key.into())),
            (
                "after_seq".into(),
                JsonValue::Number(JsonNumber::Unsigned(after_seq)),
            ),
            ("batch_key".into(), JsonValue::String(keys[0].into())),
            (
                "batch_keys".into(),
                JsonValue::Array(
                    keys.iter()
                        .map(|key| JsonValue::String((*key).into()))
                        .collect(),
                ),
            ),
            (
                "ordinal".into(),
                JsonValue::Number(JsonNumber::Unsigned(ordinal as u64)),
            ),
            (
                "sources".into(),
                JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                    ("collection".into(), JsonValue::String("tasks".into())),
                    ("id".into(), JsonValue::String(keys[0].into())),
                    ("version".into(), JsonValue::Number(JsonNumber::Unsigned(8))),
                    ("operation".into(), JsonValue::String("replace".into())),
                ]))]),
            ),
            (
                "event".into(),
                super::super::sanitized_audit_event_value(&event(key)).clone(),
            ),
        ]),
    }
}

pub(crate) fn audit_record(event: &SanitizedAuditEvent, seq: u64) -> AuditRecord {
    let JsonValue::Object(fields) = super::super::sanitized_audit_event_value(event) else {
        panic!("fixture event object");
    };
    let JsonValue::String(actor) = &fields["actor"] else {
        panic!("fixture actor")
    };
    let JsonValue::String(action) = &fields["action"] else {
        panic!("fixture action")
    };
    AuditRecord {
        seq,
        ts: std::time::UNIX_EPOCH + Duration::from_secs(seq),
        actor: actor.clone(),
        action: action.clone(),
        scope: fields["scope"].clone(),
        correlation_id: fields["correlationId"].clone(),
        data: fields["data"].clone(),
        prev_hash: format!("h{}", seq.saturating_sub(1)),
        hash: format!("h{seq}"),
        raw: wefton_foundation::core_error::JsonValue::Null,
    }
}

fn observations(through: u64) -> Vec<AuditRecord> {
    (1..=through)
        .map(|seq| {
            let mut record = audit_record(&event("observation"), seq);
            record.data = JsonValue::Object(BTreeMap::new());
            record
        })
        .collect()
}

fn barrier() -> &'static Path {
    if cfg!(windows) {
        Path::new(r"C:\authorized\locks\audit-obligations.lock")
    } else {
        Path::new("/authorized/locks/audit-obligations.lock")
    }
}

fn budget() -> AuditRelayBudget {
    AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    }
}

fn exhausted(limit: &str, cleared: u64) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "audit relay budget exhausted".into(),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("audit_relay_budget_exhausted".into()),
            ),
            ("limit".into(), JsonValue::String(limit.into())),
            (
                "cleared".into(),
                JsonValue::Number(JsonNumber::Unsigned(cleared)),
            ),
            ("remaining".into(), JsonValue::Bool(true)),
        ]),
    }
}

fn invalid_evidence() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "invalid audit obligation evidence".into(),
        details: BTreeMap::new(),
    }
}

fn counters(budget: &AuditRelayBudget, rows: u32, steps: u32, cleared: u32, elapsed: Duration) {
    let expected = AuditRelayBudget {
        rows_used: rows,
        steps_used: steps,
        cleared,
        last_elapsed: elapsed,
        ..budget.clone()
    };
    assert_eq!(*budget, expected);
}

fn row_calls(database: &str, key: &str, cursor: u64) -> Vec<String> {
    let mut calls = vec![
        format!("{database}.get:{COLLECTION}:{key}"),
        format!("audit.read:{cursor}"),
    ];
    if cursor != 0 {
        calls.push("audit.read:0".into());
    }
    calls.extend([
        format!("audit.append:{key}"),
        format!("{database}.delete:{COLLECTION}:{key}:Some(1)"),
    ]);
    calls
}

fn initial_calls(database: &str) -> Vec<String> {
    let mut calls = vec![format!("global.acquire:{}", barrier().display())];
    if database != "global" {
        calls.push(format!("state.project:{database}"));
    }
    calls.push(format!("{database}.list:{COLLECTION}"));
    calls
}

struct Script {
    values: RefCell<VecDeque<Duration>>,
    last: Cell<Duration>,
}

impl Script {
    fn new(values: &[Duration]) -> Self {
        Self {
            values: RefCell::new(values.iter().copied().collect()),
            last: Cell::new(Duration::ZERO),
        }
    }

    fn elapsed(&self) -> Duration {
        if let Some(next) = self.values.borrow_mut().pop_front() {
            self.last.set(next);
        }
        self.last.get()
    }
}

fn run(state: &FakeState, budget: &mut AuditRelayBudget) -> Result<(), WeftonError> {
    super::super::relay_audit_obligations(
        state,
        barrier(),
        None,
        &held_value_registry(),
        budget,
        &|| Duration::ZERO,
    )
}

#[test]
fn relay_budget_invalid_before_effects() {
    let _: PublicRelayFn = super::super::relay_audit_obligations;
    let _: PublicValidateFn = crate::store::validate_audited_batch;
    let state = FakeState::new(Vec::new());
    let mut variants = vec![budget(); 4];
    variants[0].max_clear_attempts = 0;
    variants[1].max_rows = 0;
    variants[2].max_steps = 0;
    variants[3].max_elapsed = Duration::ZERO;
    let invalid = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid audit relay budget".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("audit_relay_budget_invalid".into()),
        )]),
    };
    for mut limits in variants {
        let original = limits.clone();
        assert_eq!(
            super::super::relay_audit_obligations(
                &state,
                barrier(),
                None,
                &held_value_registry(),
                &mut limits,
                &|| panic!("invalid budget must not query elapsed"),
            ),
            Err(invalid.clone())
        );
        assert_eq!(limits, original);
    }
    state.no_access();
}

#[test]
fn relay_first_batch_ignores_slow_and_backwards_clock() {
    // The first batch always relays: a busy host must not fail the relay
    // even when every elapsed reading is already past the 1 s admission
    // budget, and a backwards clock cannot fail it either.
    let slow = Duration::from_secs(2);
    let key = "audit.obligation/61";
    for rows in [vec![], vec![pending_row(&[key], 0, 0)]] {
        let cleared = u32::from(!rows.is_empty());
        let state = FakeState::new(rows);
        let mut limits = budget();
        limits.max_elapsed = Duration::from_secs(1);
        assert_eq!(
            super::super::relay_audit_obligations(
                &state,
                barrier(),
                None,
                &held_value_registry(),
                &mut limits,
                &|| slow,
            ),
            Ok(())
        );
        counters(&limits, cleared, cleared, cleared, slow);
        let mut expected = initial_calls("global");
        if cleared == 1 {
            expected.extend(row_calls("global", key, 0));
            expected.push(format!("global.list:{COLLECTION}"));
        }
        expected.push("global.release".into());
        assert_eq!(state.calls(), expected);
        assert!(state.global.rows.lock().fixture().is_empty());
    }
    let state = FakeState::new(Vec::new());
    let script = Script::new(&[Duration::from_secs(1), Duration::ZERO]);
    let mut limits = budget();
    assert_eq!(
        super::super::relay_audit_obligations(
            &state,
            barrier(),
            None,
            &held_value_registry(),
            &mut limits,
            &|| script.elapsed()
        ),
        Ok(())
    );
    counters(&limits, 0, 0, 0, Duration::ZERO);
    assert_eq!(
        state.calls(),
        vec![
            format!("global.acquire:{}", barrier().display()),
            format!("global.list:{COLLECTION}"),
            "global.release".into()
        ]
    );
}

#[test]
fn relay_persistent_write_conflict_keeps_stable_budget_reason() {
    // The bound still holds when the relay cannot write at all: every
    // delete conflicts, so the relay fails with the same stable reason
    // instead of looping, even on a slow host.
    let key = "audit.obligation/61";
    let row = pending_row(&[key], 0, 0);
    let state = FakeState::new(vec![row.clone()]);
    state.conflict_mode();
    let mut limits = budget();
    limits.max_elapsed = Duration::from_secs(1);
    let slow = Duration::from_secs(2);
    assert_eq!(
        super::super::relay_audit_obligations(
            &state,
            barrier(),
            None,
            &held_value_registry(),
            &mut limits,
            &|| slow,
        ),
        Err(exhausted("attempts", 0))
    );
    counters(&limits, 1, 0, 0, slow);
    let mut expected = initial_calls("global");
    let mut prefix = row_calls("global", key, 0);
    prefix.pop();
    expected.extend(prefix);
    for _ in 0..3 {
        expected.extend([
            format!("global.delete:{COLLECTION}:{key}:Some(1)"),
            format!("global.get:{COLLECTION}:{key}"),
        ]);
    }
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);
    assert_eq!(state.global.rows.lock().fixture().get(key), Some(&row));
}

#[test]
fn relay_refuses_relative_barrier_before_effects() {
    let state = FakeState::new(Vec::new());
    let mut limits = budget();
    limits.max_steps = 0;
    let original = limits.clone();
    assert_eq!(
        super::super::relay_audit_obligations(
            &state,
            Path::new("locks/audit-obligations.lock"),
            None,
            &held_value_registry(),
            &mut limits,
            &|| panic!("no elapsed query")
        ),
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "lock path must be absolute".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("lock_path_not_absolute".into())
            )]),
        })
    );
    assert_eq!(limits, original);
    state.no_access();
}
