use super::tests::{FakeState, audit_record, event, pending_row};
use super::*;
use crate::audit::relay_audit_obligations;
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::redact::held_value_registry;

fn locked<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match value.lock() {
        Ok(guard) => guard,
        Err(_) => panic!("fixture lock failed"),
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

fn invalid_evidence() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "invalid audit obligation evidence".into(),
        details: BTreeMap::new(),
    }
}

fn barrier() -> &'static Path {
    if cfg!(windows) {
        Path::new(r"C:\authorized\locks\audit-obligations.lock")
    } else {
        Path::new("/authorized/locks/audit-obligations.lock")
    }
}

fn run(state: &FakeState, limits: &mut AuditRelayBudget) -> Result<(), WeftonError> {
    relay_audit_obligations(
        state,
        barrier(),
        None,
        &held_value_registry(),
        limits,
        &|| Duration::ZERO,
    )
}

fn initial_calls() -> Vec<String> {
    vec![
        format!("global.acquire:{}", barrier().display()),
        format!("global.list:{COLLECTION}"),
    ]
}

#[test]
fn relay_missing_higher_manifest_member_is_integrity() {
    let keys = ["audit.obligation/6531", "audit.obligation/6532"];
    let row = pending_row(&keys, 0, 0);
    let state = FakeState::new(vec![row.clone()]);
    let mut limits = budget();
    let result = run(&state, &mut limits);
    assert!(result == Err(invalid_evidence()), "wrong integrity refusal");
    let mut expected = initial_calls();
    expected.extend([
        format!("global.get:{COLLECTION}:{}", keys[0]),
        "audit.read:0".into(),
        "global.release".into(),
    ]);
    assert!(
        state.calls() == expected,
        "unexpected call after history read"
    );
    assert!(
        locked(&state.global.rows).get(keys[0]) == Some(&row),
        "row changed"
    );
    assert!(locked(&state.audit.history).is_empty(), "history changed");
    assert!(limits.cleared == 0, "missing manifest was cleared");
}

#[test]
fn relay_missing_higher_manifest_member_with_evidence_succeeds() {
    let keys = ["audit.obligation/6531", "audit.obligation/6532"];
    let state = FakeState::new(vec![pending_row(&keys, 0, 2)]);
    let mut history = Vec::new();
    for seq in 1..=2 {
        let mut record = audit_record(&event("observation"), seq);
        record.data = JsonValue::Object(BTreeMap::new());
        history.push(record);
    }
    history.extend([
        audit_record(&event(keys[0]), 3),
        audit_record(&event(keys[1]), 4),
    ]);
    *locked(&state.audit.history) = history.clone();
    let mut limits = budget();
    let result = run(&state, &mut limits);
    assert!(result == Ok(()), "confirmed manifest refused");
    let mut expected = initial_calls();
    expected.extend([
        format!("global.get:{COLLECTION}:{}", keys[0]),
        "audit.read:2".into(),
        "audit.read:0".into(),
        format!("audit.append:{}", keys[0]),
        format!("global.delete:{COLLECTION}:{}:Some(1)", keys[0]),
        format!("global.list:{COLLECTION}"),
        "global.release".into(),
    ]);
    assert!(state.calls() == expected, "wrong confirmation sequence");
    assert!(
        *locked(&state.audit.history) == history,
        "confirmed history changed"
    );
    assert!(
        locked(&state.global.rows).is_empty(),
        "confirmed row retained"
    );
    assert!(limits.cleared == 1, "wrong confirmed progress");
}

#[test]
fn relay_cleared_lower_manifest_member_still_recovers() {
    let keys = ["audit.obligation/6531", "audit.obligation/6532"];
    let state = FakeState::new(vec![pending_row(&keys, 1, 0)]);
    *locked(&state.audit.history) = vec![audit_record(&event(keys[0]), 1)];
    let result = run(&state, &mut budget());
    assert!(result == Ok(()), "cleared lower ordinal refused");
    let mut expected = initial_calls();
    expected.extend([
        format!("global.get:{COLLECTION}:{}", keys[1]),
        "audit.read:0".into(),
        format!("audit.append:{}", keys[1]),
        format!("global.delete:{COLLECTION}:{}:Some(1)", keys[1]),
        format!("global.list:{COLLECTION}"),
        "global.release".into(),
    ]);
    assert!(
        state.calls() == expected,
        "wrong lower-ordinal recovery sequence"
    );
    assert!(
        locked(&state.global.rows).is_empty(),
        "recovered row retained"
    );
}

fn source_row(operation: &str, version: u64) -> StoredRecord {
    let mut row = pending_row(&["audit.obligation/6531"], 0, 0);
    let Some(JsonValue::Array(sources)) = row.fields.get_mut("sources") else {
        panic!("fixture sources");
    };
    let Some(JsonValue::Object(fields)) = sources.first_mut() else {
        panic!("fixture source object");
    };
    fields.insert("operation".into(), JsonValue::String(operation.into()));
    fields.insert(
        "version".into(),
        JsonValue::Number(JsonNumber::Unsigned(version)),
    );
    row
}

fn assert_source_untouched(state: &FakeState, row: &StoredRecord) {
    let mut expected = initial_calls();
    expected.push("global.release".into());
    assert!(
        state.calls() == expected,
        "source corruption reached row effects"
    );
    assert!(
        locked(&state.global.rows).get(&row.id) == Some(row),
        "row changed"
    );
    assert!(locked(&state.audit.history).is_empty(), "history changed");
}

#[test]
fn relay_insert_source_version_eight_is_integrity() {
    let row = source_row("insert", 8);
    let state = FakeState::new(vec![row.clone()]);
    let result = run(&state, &mut budget());
    assert!(
        result == Err(invalid_evidence()),
        "wrong source integrity refusal"
    );
    assert_source_untouched(&state, &row);
}

#[test]
fn relay_replace_source_version_one_is_integrity() {
    let row = source_row("replace", 1);
    let state = FakeState::new(vec![row.clone()]);
    let result = run(&state, &mut budget());
    assert!(
        result == Err(invalid_evidence()),
        "wrong source integrity refusal"
    );
    assert_source_untouched(&state, &row);
}

#[test]
fn relay_zero_source_version_is_integrity() {
    let row = source_row("delete", 0);
    let state = FakeState::new(vec![row.clone()]);
    let result = run(&state, &mut budget());
    assert!(
        result == Err(invalid_evidence()),
        "wrong source integrity refusal"
    );
    assert_source_untouched(&state, &row);
}

#[test]
fn relay_delete_source_version_three_succeeds() {
    let row = source_row("delete", 3);
    let key = row.id.clone();
    let state = FakeState::new(vec![row]);
    let result = run(&state, &mut budget());
    assert!(result == Ok(()), "valid delete source refused");
    let mut expected = initial_calls();
    expected.extend([
        format!("global.get:{COLLECTION}:{key}"),
        "audit.read:0".into(),
        format!("audit.append:{key}"),
        format!("global.delete:{COLLECTION}:{key}:Some(1)"),
        format!("global.list:{COLLECTION}"),
        "global.release".into(),
    ]);
    assert!(state.calls() == expected, "wrong delete-source sequence");
    assert!(locked(&state.global.rows).is_empty(), "valid row retained");
}

struct NoAccessState {
    calls: AtomicUsize,
}

impl NoAccessState {
    fn accessed(&self) -> ! {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("path refusal accessed a port");
    }
}

impl StatePorts for NoAccessState {
    fn store(&self) -> &dyn StorePort {
        self.accessed()
    }
    fn audit(&self) -> &dyn AuditPort {
        self.accessed()
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        self.accessed()
    }
    fn filesystem(&self) -> &dyn crate::filesystem::FilesystemPort {
        self.accessed()
    }
    fn credentials(&self) -> &dyn crate::credentials::CredentialPort {
        self.accessed()
    }
}

fn relative_refusal(path: &str, invalid_budget: bool) -> Result<(), WeftonError> {
    let state = NoAccessState {
        calls: AtomicUsize::new(0),
    };
    let elapsed_calls = Cell::new(0);
    let mut limits = budget();
    if invalid_budget {
        limits.max_steps = 0;
    }
    let original = limits.clone();
    let result = relay_audit_obligations(
        &state,
        Path::new(path),
        None,
        &held_value_registry(),
        &mut limits,
        &|| {
            elapsed_calls.set(elapsed_calls.get() + 1);
            Duration::ZERO
        },
    );
    assert!(limits == original, "path refusal changed budget");
    assert!(
        state.calls.load(Ordering::SeqCst) == 0,
        "path refusal accessed ports"
    );
    assert!(elapsed_calls.get() == 0, "path refusal sampled elapsed");
    result
}

fn relative_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "lock path must be absolute".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("lock_path_not_absolute".into()),
        )]),
    }
}

#[test]
fn relay_relative_barrier_valid_budget_is_before_effects() {
    let result = relative_refusal("locks/audit-obligations.lock", false);
    assert!(
        result == Err(relative_error()),
        "wrong valid-budget path refusal"
    );
}

#[test]
fn relay_relative_barrier_invalid_budget_is_before_effects() {
    let result = relative_refusal("locks/audit-obligations.lock", true);
    assert!(
        result == Err(relative_error()),
        "wrong invalid-budget path refusal"
    );
}

#[test]
fn relay_windows_relative_forms_are_before_effects() {
    for path in [r"C:foo", r"\foo"] {
        for invalid_budget in [false, true] {
            let result = relative_refusal(path, invalid_budget);
            assert!(
                result == Err(relative_error()),
                "wrong relative Windows path refusal"
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn relay_windows_absolute_drive_and_unc_reach_acquisition() {
    for path in [r"C:\x\audit.lock", r"\\server\share\audit.lock"] {
        let state = FakeState::new(Vec::new());
        let upstream = super::tests::io_error();
        *locked(&state.global.failure) = Some(("acquire", upstream.clone()));
        let mut limits = budget();
        let expected_limits = limits.clone();
        let result = relay_audit_obligations(
            &state,
            Path::new(path),
            None,
            &held_value_registry(),
            &mut limits,
            &|| Duration::ZERO,
        );
        assert!(
            result == Err(upstream),
            "absolute path failed before acquisition"
        );
        assert!(
            state.calls() == vec![format!("global.acquire:{path}")],
            "wrong first call"
        );
        assert!(limits == expected_limits, "wrong acquisition accounting");
    }
}
