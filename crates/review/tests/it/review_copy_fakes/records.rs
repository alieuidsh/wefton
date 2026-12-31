use super::*;

pub(crate) fn replace_on_second_read(state: &Arc<FakeState>, task: &str, prepared: &str) {
    let record = state
        .store
        .get("tasks", prepared)
        .expect("prepared read")
        .expect("prepared task");
    *state
        .store
        .replacement
        .lock()
        .expect("fake replacement lock") = Some((task.to_string(), record, 0));
}

pub(crate) fn replace_before_update(state: &Arc<FakeState>, task: &str, prepared: &str) {
    let record = state
        .store
        .get("tasks", prepared)
        .expect("prepared read")
        .expect("prepared task");
    *state
        .store
        .update_replacement
        .lock()
        .expect("fake replacement lock") = Some((task.to_string(), record));
}

pub(crate) fn task_review_copy(state: &Arc<FakeState>, task: &str) -> Option<JsonValue> {
    state
        .store
        .get("tasks", task)
        .expect("test task read")
        .and_then(|record| record.fields.get("reviewCopy").cloned())
}

pub(crate) fn audit_data(
    state: &Arc<FakeState>,
    action: &str,
) -> Vec<(String, BTreeMap<String, JsonValue>)> {
    state
        .audit
        .records
        .lock()
        .expect("fake audit lock")
        .iter()
        .filter_map(|record| {
            if record.action != action {
                return None;
            }
            match (&record.scope, &record.data) {
                (JsonValue::String(scope), JsonValue::Object(data)) => {
                    Some((scope.clone(), data.clone()))
                }
                _ => None,
            }
        })
        .collect()
}

pub(crate) fn fail_audit(state: &Arc<FakeState>) {
    state.audit.fail_append.store(true, Ordering::SeqCst);
}

pub(crate) fn restore_audit(state: &Arc<FakeState>) {
    state.audit.fail_append.store(false, Ordering::SeqCst);
}

pub(crate) fn audit_attempts(state: &Arc<FakeState>) -> u64 {
    state.audit.attempts.load(Ordering::SeqCst)
}

pub(crate) fn audit_reasons(state: &Arc<FakeState>, action: &str) -> Vec<String> {
    audit_data(state, action)
        .into_iter()
        .filter_map(|(_, data)| match data.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason.clone()),
            _ => None,
        })
        .collect()
}
