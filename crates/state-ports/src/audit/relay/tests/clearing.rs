//! Relay clearing, ordering and budget accounting.

use super::fake_ports::{DeleteAction, FakeState, FixtureValue};
use super::*;

#[test]
fn relay_clears_in_key_ordinal_order_and_verifies_empty() {
    let a = ["audit.obligation/6230", "audit.obligation/6131"];
    let b = ["audit.obligation/6330", "audit.obligation/6031"];
    let state = FakeState::new(vec![
        pending_row(&b, 1, 0),
        pending_row(&a, 1, 0),
        pending_row(&b, 0, 0),
        pending_row(&a, 0, 0),
    ]);
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Ok(()));
    counters(&limits, 4, 4, 4, Duration::ZERO);
    let mut expected = initial_calls("global");
    for key in a.iter().chain(b.iter()) {
        expected.extend(row_calls("global", key, 0));
    }
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert!(state.global.rows.lock().fixture().is_empty());
    let keys = state
        .audit
        .history
        .lock()
        .fixture()
        .iter()
        .map(|r| record_key(r).fixture().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        a.into_iter()
            .chain(b)
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
}

#[test]
fn relay_clears_a_check_only_batch_without_sources() {
    // A work fence with no row changes files obligations with empty sources;
    // the relay still confirms and clears them.
    let key = "audit.obligation/6531";
    let mut row = pending_row(&[key], 0, 0);
    row.fields
        .insert("sources".into(), JsonValue::Array(vec![]));
    let state = FakeState::new(vec![row]);
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Ok(()));
    assert!(state.global.rows.lock().fixture().is_empty());
}

#[test]
fn relay_confirms_existing_append_without_duplicate() {
    let key = "audit.obligation/6531";
    let state = FakeState::new(vec![pending_row(&[key], 0, 5)]);
    let original = audit_record(&event(key), 6);
    let mut history = observations(5);
    history.push(original.clone());
    *state.audit.history.lock().fixture() = history.clone();
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Ok(()));
    counters(&limits, 1, 1, 1, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", key, 5));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert_eq!(*state.audit.history.lock().fixture(), history);
    assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 0);
    assert_eq!(state.audit.history.lock().fixture().last(), Some(&original));
    assert!(state.global.rows.lock().fixture().is_empty());
}

#[test]
fn relay_conflict_one_reread_then_attempts_exhausted() {
    let key = "audit.obligation/6531";
    let row = pending_row(&[key], 0, 0);
    let state = FakeState::new(vec![row.clone()]);
    state.conflict_mode();
    state
        .audit
        .history
        .lock()
        .fixture()
        .push(audit_record(&event(key), 1));
    let mut limits = budget();
    assert_eq!(run(&state, &mut limits), Err(exhausted("attempts", 0)));
    counters(&limits, 1, 0, 0, Duration::ZERO);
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
    assert_eq!(state.audit.history.lock().fixture().len(), 1);

    let absent = FakeState::new(vec![row.clone()]);
    absent.global.deletes.lock().fixture().extend([
        DeleteAction::Conflict,
        DeleteAction::Conflict,
        DeleteAction::Absent,
    ]);
    let mut limits = budget();
    assert_eq!(run(&absent, &mut limits), Ok(()));
    counters(&limits, 1, 1, 1, Duration::ZERO);
    let last = expected.len() - 1;
    expected.insert(last, format!("global.list:{COLLECTION}"));
    assert_eq!(absent.calls(), expected);

    let changed = FakeState::new(vec![row.clone()]);
    let mut successor = row;
    successor.version = 2;
    changed
        .global
        .deletes
        .lock()
        .fixture()
        .push_back(DeleteAction::Changed(successor.clone()));
    assert_eq!(run(&changed, &mut budget()), Err(invalid_evidence()));
    let mut changed_calls = initial_calls("global");
    changed_calls.extend(row_calls("global", key, 0));
    changed_calls.extend([
        format!("global.get:{COLLECTION}:{key}"),
        "global.release".into(),
    ]);
    assert_eq!(changed.calls(), changed_calls);
    assert_eq!(
        changed.global.rows.lock().fixture().get(key),
        Some(&successor)
    );
}

#[test]
fn relay_rows_limit_keeps_cleared_rows() {
    let keys = [
        "audit.obligation/61",
        "audit.obligation/62",
        "audit.obligation/63",
    ];
    let state = FakeState::new(keys.iter().map(|key| pending_row(&[*key], 0, 0)).collect());
    let mut limits = budget();
    limits.max_rows = 2;
    assert_eq!(run(&state, &mut limits), Err(exhausted("rows", 2)));
    counters(&limits, 2, 2, 2, Duration::ZERO);
    let mut expected = initial_calls("global");
    for key in &keys[..2] {
        expected.extend(row_calls("global", key, 0));
    }
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);
    assert_eq!(
        state
            .global
            .rows
            .lock()
            .fixture()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec![keys[2].to_string()]
    );
    assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 2);
    assert_eq!(run(&state, &mut budget()), Ok(()));
    expected.extend(initial_calls("global"));
    expected.extend(row_calls("global", keys[2], 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert_eq!(state.audit.new_lines.load(Ordering::SeqCst), 3);
}

#[test]
fn relay_armed_deadline_fails_later_pass_with_stable_reason() {
    // All work after the first clear shares the caller’s elapsed window.
    let first = "audit.obligation/61";
    let late = "audit.obligation/62";
    let state = FakeState::new(vec![pending_row(&[first], 0, 0)]);
    *state.global.restock.lock().fixture() = vec![pending_row(&[late], 0, 0)];
    let mut values = vec![Duration::from_secs(2); 14];
    values.push(Duration::from_secs(20));
    let script = Script::new(&values);
    let mut limits = budget();
    assert_eq!(
        relay_with_barrier(
            &state,
            barrier(),
            None,
            &held_value_registry(),
            &mut limits,
            &|| script.elapsed()
        ),
        Err(exhausted("deadline", 1))
    );
    counters(&limits, 1, 1, 1, Duration::from_secs(20));
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", first, 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(state.calls(), expected);
    assert_eq!(
        state
            .global
            .rows
            .lock()
            .fixture()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec![late.to_string()]
    );
}

#[test]
fn relay_tie_priority_deadline_steps_rows_attempts() {
    // Exhausting steps must still allow an empty final scan.
    let state = FakeState::new(Vec::new());
    let mut limits = budget();
    limits.max_steps = 1;
    limits.steps_used = 1;
    assert_eq!(run(&state, &mut limits), Ok(()));
    counters(&limits, 0, 1, 0, Duration::ZERO);
    let mut expected = initial_calls("global");
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);

    // End to end the armed deadline still wins ties: the first pass clears
    // one row (consuming the single row of the budget) and the second pass
    // trips on deadline even though rows are exhausted too.
    let first = "audit.obligation/61";
    let late = "audit.obligation/62";
    let armed = FakeState::new(vec![pending_row(&[first], 0, 0)]);
    *armed.global.restock.lock().fixture() = vec![pending_row(&[late], 0, 0)];
    let mut limits = budget();
    limits.max_rows = 1;
    let mut values = vec![Duration::from_secs(2); 14];
    values.push(Duration::from_secs(20));
    let script = Script::new(&values);
    assert_eq!(
        relay_with_barrier(
            &armed,
            barrier(),
            None,
            &held_value_registry(),
            &mut limits,
            &|| script.elapsed()
        ),
        Err(exhausted("deadline", 1))
    );
    counters(&limits, 1, 1, 1, Duration::from_secs(20));
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", first, 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    assert_eq!(armed.calls(), expected);

    let steps_only = FakeState::new(vec![pending_row(&[first], 0, 0)]);
    let mut limits = budget();
    limits.max_steps = 1;
    limits.steps_used = 1;
    assert_eq!(run(&steps_only, &mut limits), Err(exhausted("steps", 0)));
    assert_eq!(
        steps_only.calls(),
        vec![
            format!("global.acquire:{}", barrier().display()),
            format!("global.list:{COLLECTION}"),
            "global.release".into()
        ]
    );

    let keys = [
        "audit.obligation/61",
        "audit.obligation/62",
        "audit.obligation/63",
    ];
    let rows_and_steps =
        FakeState::new(keys.iter().map(|key| pending_row(&[*key], 0, 0)).collect());
    let mut limits = budget();
    limits.max_rows = 2;
    limits.max_steps = 2;
    assert_eq!(
        run(&rows_and_steps, &mut limits),
        Err(exhausted("steps", 2))
    );
    counters(&limits, 2, 2, 2, Duration::ZERO);
    let mut expected = initial_calls("global");
    for key in &keys[..2] {
        expected.extend(row_calls("global", key, 0));
    }
    expected.push("global.release".into());
    assert_eq!(rows_and_steps.calls(), expected);

    for (steps, rows, elapsed, expected) in [
        (512, 64, Duration::from_secs(10), "deadline"),
        (512, 64, Duration::ZERO, "steps"),
        (0, 64, Duration::ZERO, "rows"),
        (0, 0, Duration::ZERO, "attempts"),
    ] {
        let mut limits = budget();
        limits.steps_used = steps;
        limits.rows_used = rows;
        let mut work = Work {
            budget: &mut limits,
            elapsed: &|| elapsed,
            attempts: BTreeMap::new(),
            deadline_failed: false,
            retry: Reservation::new(state.store(), crate::store::DEFAULT_LOCK_TIMEOUT),
            armed_at: Some(Duration::ZERO),
        };
        assert_eq!(work.check(true, true, Some(3)), Err(exhausted(expected, 0)));
        counters(&limits, rows, steps, 0, elapsed);
    }

    let key = "audit.obligation/61";
    let conflict = FakeState::new(vec![pending_row(&[key], 0, 0)]);
    conflict.conflict_mode();
    let mut limits = budget();
    limits.max_steps = 1;
    assert_eq!(run(&conflict, &mut limits), Err(exhausted("attempts", 0)));
    counters(&limits, 1, 0, 0, Duration::ZERO);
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
    assert_eq!(conflict.calls(), expected);
}

#[test]
fn relay_shares_budget_across_two_calls() {
    let keys = [
        "audit.obligation/61",
        "audit.obligation/62",
        "audit.obligation/63",
    ];
    let mut state = FakeState::new(vec![pending_row(&[keys[0]], 0, 0)]);
    state.project(
        "p1",
        keys[1..]
            .iter()
            .map(|key| pending_row(&[*key], 0, 0))
            .collect(),
    );
    let mut limits = budget();
    limits.max_rows = 2;
    let elapsed = Duration::from_millis(200);
    let clock = || elapsed;
    assert_eq!(
        relay_with_barrier(
            &state,
            barrier(),
            None,
            &held_value_registry(),
            &mut limits,
            &clock
        ),
        Ok(())
    );
    counters(&limits, 1, 1, 1, elapsed);
    assert_eq!(
        relay_with_barrier(
            &state,
            barrier(),
            Some("p1"),
            &held_value_registry(),
            &mut limits,
            &clock
        ),
        Err(exhausted("rows", 2))
    );
    counters(&limits, 2, 2, 2, elapsed);
    let mut expected = initial_calls("global");
    expected.extend(row_calls("global", keys[0], 0));
    expected.extend([format!("global.list:{COLLECTION}"), "global.release".into()]);
    expected.extend(initial_calls("p1"));
    expected.extend(row_calls("p1", keys[1], 0));
    expected.push("global.release".into());
    assert_eq!(state.calls(), expected);
    assert_eq!(state.projects["p1"].rows.lock().fixture().len(), 1);
}
