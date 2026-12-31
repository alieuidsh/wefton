//! Relay faults: io errors, corrupt evidence and contention.

use super::fake_ports::{FakeState, FixtureValue, RetryClock, io_error};
use super::*;

#[test]
fn relay_propagates_io_error_and_releases_lock() {
    let key = "audit.obligation/61";
    let state = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    *state.audit.failure.lock().fixture() = Some(("read", io_error()));
    *state.global.release_error.lock().fixture() = Some(invalid_evidence());
    assert_eq!(run(&state, &mut budget()), Err(io_error()));
    let mut expected = initial_calls("global");
    expected.extend([
        format!("global.get:{COLLECTION}:{key}"),
        "audit.read:0".into(),
        "global.release".into(),
    ]);
    assert_eq!(state.calls(), expected);
    assert_eq!(state.global.rows.lock().fixture().len(), 1);

    let release_failure = FakeState::new(Vec::new());
    *release_failure.global.release_error.lock().fixture() = Some(io_error());
    let mut limits = budget();
    assert_eq!(run(&release_failure, &mut limits), Err(io_error()));
    counters(&limits, 0, 0, 0, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.push("global.release".into());
    assert_eq!(release_failure.calls(), expected);

    let ambiguous = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    *ambiguous.audit.after_write_error.lock().fixture() = Some(io_error());
    assert_eq!(run(&ambiguous, &mut budget()), Err(io_error()));
    let mut expected = initial_calls("global");
    let mut prefix = row_calls("global", key, 0);
    prefix.pop();
    expected.extend(prefix);
    expected.push("global.release".into());
    assert_eq!(ambiguous.calls(), expected);
    assert_eq!(run(&ambiguous, &mut budget()), Ok(()));
    expected.extend(initial_calls("global"));
    expected.extend(row_calls("global", key, 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(ambiguous.calls(), expected);
    assert_eq!(ambiguous.audit.new_lines.load(Ordering::SeqCst), 1);
}

#[test]
fn relay_confirmation_returns_older_event_is_integrity_failure() {
    let key = "audit.obligation/6531";
    let state = FakeState::new(vec![pending_row(&[key], 0, 5)]);
    let mut history = observations(5);
    history.push(audit_record(&event(key), 6));
    *state.audit.history.lock().fixture() = history.clone();
    *state.audit.returned.lock().fixture() = Some(audit_record(&event(key), 5));
    let mut limits = budget();
    assert_eq!(
        run(&state, &mut limits),
        Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "audit key precedes cursor".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("audit_key_before_cursor".into())
            )]),
        })
    );
    counters(&limits, 1, 0, 0, Duration::ZERO);
    let mut expected = initial_calls("global");
    let mut prefix = row_calls("global", key, 5);
    prefix.pop();
    expected.extend(prefix);
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);
    assert_eq!(state.global.rows.lock().fixture().len(), 1);
    assert_eq!(*state.audit.history.lock().fixture(), history);
}

#[test]
fn relay_rejects_corrupt_rows_and_reconstruction() {
    let key = "audit.obligation/6531";
    let row = pending_row(&[key], 0, 0);
    let mut cases = Vec::new();
    let mut bad = row.clone();
    bad.version = 2;
    cases.push(bad);
    for (field, value) in [
        ("key", JsonValue::String("different".into())),
        ("after_seq", JsonValue::Number(JsonNumber::Signed(0))),
        ("ordinal", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("batch_key", JsonValue::String("different".into())),
        ("batch_keys", JsonValue::Array(vec![])),
        ("sources", JsonValue::String("nope".into())),
        ("event", JsonValue::Object(BTreeMap::new())),
    ] {
        let mut bad = row.clone();
        bad.fields.insert(field.into(), value);
        cases.push(bad);
    }
    for bad in cases {
        let state = FakeState::new(vec![bad]);
        let mut limits = budget();
        assert_eq!(
            run(&state, &mut limits),
            Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "invalid audit obligation evidence".into(),
                details: BTreeMap::new(),
            })
        );
        counters(&limits, 0, 0, 0, Duration::ZERO);
        let mut expected = initial_calls("global");
        expected.push("global.release".into());
        assert_eq!(state.calls(), expected);
        assert_eq!(state.global.rows.lock().fixture().len(), 1);
    }
    let state = FakeState::new(vec![row]);
    let mut held = held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "human");
    let mut limits = budget();
    assert_eq!(
        relay_with_barrier(&state, barrier(), None, &held, &mut limits, &|| {
            Duration::ZERO
        }),
        Err(invalid_evidence())
    );
    counters(&limits, 0, 0, 0, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);
}

#[test]
fn relay_rejects_invalid_history_before_append() {
    let key = "audit.obligation/6531";
    let mut mismatch = audit_record(&event(key), 1);
    mismatch.action = "different".into();
    let mut gap = observations(3);
    gap.remove(1);
    for history in [
        vec![audit_record(&event(key), 1), audit_record(&event(key), 2)],
        vec![mismatch],
        gap,
    ] {
        let state = FakeState::new(vec![pending_row(&[key], 0, 0)]);
        *state.audit.history.lock().fixture() = history;
        let mut limits = budget();
        assert_eq!(run(&state, &mut limits), Err(invalid_evidence()));
        counters(&limits, 1, 0, 0, Duration::ZERO);
        let mut expected = initial_calls("global");
        expected.extend([
            format!("global.get:{COLLECTION}:{key}"),
            "audit.read:0".into(),
            "global.release".into(),
        ]);
        assert_eq!(state.calls(), expected);
    }
}

#[test]
fn relay_history_seq_overflow_is_integrity() {
    let key = "audit.obligation/6531";
    let row = pending_row(&[key], 0, 0);
    let state = FakeState::new(vec![row.clone()]);
    let mut max_record = audit_record(&event("observation"), 1);
    max_record.seq = u64::MAX;
    let next_record = audit_record(&event("observation"), 1);
    *state.audit.history.lock().fixture() = vec![max_record, next_record];
    let mut limits = budget();
    let result = run(&state, &mut limits);
    assert_eq!(result, Err(invalid_evidence()));
    let Err(error) = result else {
        panic!("expected integrity error");
    };
    assert!(error.code == ErrorCode::IntegrityFailure, "wrong code");
    assert!(
        error.message == "invalid audit obligation evidence",
        "wrong message"
    );
    assert!(error.details == BTreeMap::new(), "wrong details");
    counters(&limits, 1, 0, 0, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.extend([
        format!("global.get:{COLLECTION}:{key}"),
        "audit.read:0".into(),
        "global.release".into(),
    ]);
    assert_eq!(state.calls(), expected);
    assert_eq!(state.global.rows.lock().fixture().get(key), Some(&row));
}

#[test]
fn relay_checks_sparse_batch_order_before_append() {
    let keys = ["audit.obligation/6531", "audit.obligation/6532"];
    let state = FakeState::new(vec![pending_row(&keys, 1, 0)]);
    state
        .audit
        .history
        .lock()
        .fixture()
        .push(audit_record(&event(keys[0]), 1));
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Ok(()));
    counters(&limits, 1, 1, 1, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", keys[1], 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 1);
    for (ordinal, present) in [(1, None), (0, Some(keys[1]))] {
        let state = FakeState::new(vec![pending_row(&keys, ordinal, 0)]);
        if let Some(key) = present {
            state
                .audit
                .history
                .lock()
                .fixture()
                .push(audit_record(&event(key), 1));
        }
        assert_eq!(run(&state, &mut budget()), Err(invalid_evidence()));
        let mut expected = initial_calls("global");
        expected.extend([
            format!("global.get:{COLLECTION}:{}", keys[ordinal]),
            "audit.read:0".into(),
            "global.release".into(),
        ]);
        assert_eq!(state.calls(), expected);
        assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn relay_requires_successful_empty_final_scan() {
    let key = "audit.obligation/61";
    let state = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    state.global.final_scan_error.store(true, Ordering::SeqCst);
    let mut limits = budget();
    limits.max_rows = 1;
    assert_eq!(run(&state, &mut limits), Err(io_error()));
    counters(&limits, 1, 1, 1, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", key, 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert!(state.global.rows.lock().fixture().is_empty());
}

#[test]
fn relay_allows_unkeyed_observations_between_reads_and_append() {
    let key = "audit.obligation/6531";
    for before_full_read in [true, false] {
        let state = FakeState::new(vec![pending_row(&[key], 0, 5)]);
        let mut history = observations(5);
        if before_full_read {
            history.push(audit_record(&event(key), 6));
            state
                .audit
                .observation_before_full_read
                .store(true, Ordering::SeqCst);
        } else {
            state
                .audit
                .observation_before_append
                .store(true, Ordering::SeqCst);
        }
        *state.audit.history.lock().fixture() = history;
        let mut limits = budget();
        assert_eq!(run(&state, &mut limits), Ok(()));
        counters(&limits, 1, 1, 1, Duration::ZERO);
        let mut expected = initial_calls("global");
        expected.extend([
            format!("global.get:{COLLECTION}:{key}"),
            "audit.read:5".into(),
            "audit.read:0".into(),
        ]);
        if before_full_read {
            expected.push("audit.observation:7".into());
        }
        expected.push(format!("audit.append:{key}"));
        if !before_full_read {
            expected.push("audit.observation:6".into());
        }
        expected.extend([
            format!("global.delete:{COLLECTION}:{key}:Some(1)"),
            format!("global.list:{COLLECTION}"),
            "global.release".into(),
        ]);
        assert_eq!(state.calls(), expected);
        let history = state.audit.history.lock().fixture();
        assert_eq!(history.len(), 7);
        let keyed = history
            .iter()
            .filter(|record| record_key(record) == Some(key))
            .collect::<Vec<_>>();
        assert_eq!(keyed.len(), 1);
        assert_eq!(keyed[0].seq, if before_full_read { 6 } else { 7 });
        assert_eq!(
            state.audit.new_lines.load(Ordering::SeqCst),
            if before_full_read { 1 } else { 2 }
        );
    }
}

fn contention_probe(site: &str, count: usize, pending: bool, succeeds: bool) {
    use crate::store::reservation::Timer;
    let key = "audit.obligation/61";
    let rows = if pending {
        vec![pending_row(&[key], 0, 0)]
    } else {
        Vec::new()
    };
    let mut state = FakeState::new(rows);
    let clock = Arc::new(RetryClock::default());
    state.global.clock = Some(clock.clone());
    let remaining = match site {
        "read" => &state.audit.busy_reads,
        "list" => &state.global.busy_lists,
        "delete" => &state.global.busy_deletes,
        "lock" => &state.global.busy_locks,
        _ => unreachable!(),
    };
    remaining.store(count, Ordering::SeqCst);
    let mut limits = AuditRelayBudget {
        max_rows: 10,
        max_steps: 20,
        max_elapsed: Duration::from_millis(5),
        ..budget()
    };
    // Leave 5 ms of the first-pass wait for the remaining operations.
    let bound = crate::store::default_lock_options().timeout;
    let wait = bound - Duration::from_millis(5);
    clock
        .first_lock_micros
        .store(wait.as_micros() as usize, Ordering::SeqCst);
    let result = relay_with_barrier(
        &state,
        barrier(),
        None,
        &held_value_registry(),
        &mut limits,
        &|| clock.elapsed(),
    );
    let retries = count - remaining.load(Ordering::SeqCst);
    eprintln!(
        "site={site} busy={count} retries={retries} steps={} rows={} cleared={} time={:?} result={result:?}",
        limits.steps_used,
        limits.rows_used,
        limits.cleared,
        clock.elapsed()
    );
    if succeeds {
        assert_eq!(result, Ok(()));
        assert_eq!(retries, count);
        let n = u32::from(pending);
        counters(&limits, n, n, n, clock.elapsed());
        assert!(state.global.rows.lock().fixture().is_empty());
        assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), n as usize);
    } else {
        assert_eq!(result, Err(exhausted("deadline", 0)));
        assert_eq!(clock.elapsed(), bound);
        assert_eq!(limits.steps_used, 0);
        assert_eq!(state.global.rows.lock().fixture().len(), 1);
    }
    assert_eq!(
        state
            .calls()
            .iter()
            .filter(|c| c.as_str() == "global.release")
            .count(),
        if site == "lock" {
            usize::from(succeeds)
        } else {
            retries + usize::from(succeeds)
        }
    );
}

#[test]
fn relay_contention_finite() {
    contention_probe("read", 25, true, true);
}
#[test]
fn relay_contention_after_append() {
    contention_probe("delete", 25, true, true);
}
#[test]
fn relay_contention_empty_scan() {
    contention_probe("list", 25, false, true);
}
#[test]
fn relay_contention_deadline() {
    contention_probe("read", 1000, true, false);
}
#[test]
fn relay_contention_barrier() {
    contention_probe("lock", 25, true, true);
}
#[test]
fn relay_contention_baseline() {
    contention_probe("read", 0, true, true);
}

#[test]
fn relay_relisted_key_after_clear_reprocesses_as_new_work() {
    // Production obligation keys are deterministic functions of the notice
    // identity, so a key cleared in one pass may legitimately reappear in a
    // later scan as new work. Reprocessing must account it (no fresh row
    // charge, one step per clear) without duplicating audit evidence.
    let key = "audit.obligation/61";
    let state = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    *state.global.restock.lock().fixture() = vec![pending_row(&[key], 0, 0)];
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Ok(()));
    assert_eq!(
        (limits.rows_used, limits.steps_used, limits.cleared),
        (1, 2, 2)
    );
    assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 1);
    assert!(state.global.rows.lock().fixture().is_empty());
}

#[test]
fn relay_contention_after_clear_uses_one_fresh_window() {
    use crate::store::reservation::Timer;
    let key = "audit.obligation/61";
    let mut state = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    let clock = Arc::new(RetryClock::default());
    state.global.clock = Some(clock.clone());
    // Clear after using almost the whole first bound. Retry the final
    // scan past that bound, with a stationary host clock.
    let before_clear = crate::store::default_lock_options().timeout - Duration::from_millis(1);
    clock
        .first_lock_micros
        .store(before_clear.as_micros() as usize, Ordering::SeqCst);
    state.global.busy_final_lists.store(100, Ordering::SeqCst);
    let mut limits = budget();
    limits.max_elapsed = Duration::from_millis(5);
    assert_eq!(run(&state, &mut limits), Err(exhausted("deadline", 1)));
    assert_eq!(clock.elapsed(), before_clear + limits.max_elapsed);
    counters(&limits, 1, 1, 1, Duration::ZERO);
}
