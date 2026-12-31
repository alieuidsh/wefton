use super::*;

/// Stage a complete audited batch before replacing the test store's rows.
pub(super) fn apply(
    store: &FakeStore,
    changes: &[wefton_state_ports::store::AuditedChange],
) -> Result<(), WeftonError> {
    let mut records = store.records.lock().unwrap();
    let mut staged = records.clone();
    for change in changes {
        match change {
            wefton_state_ports::store::AuditedChange::Insert { collection, record } => {
                let key = (collection.clone(), record.id.clone());
                if staged.contains_key(&key) {
                    return Err(fake_error(ErrorCode::Conflict, "record already exists"));
                }
                staged.insert(
                    key,
                    StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    },
                );
            }
            wefton_state_ports::store::AuditedChange::Replace { collection, record } => {
                let key = (collection.clone(), record.id.clone());
                if staged.get(&key).map(|r| r.version) != Some(record.version) {
                    return Err(fake_error(ErrorCode::Conflict, "version conflict"));
                }
                let mut next = record.clone();
                next.version += 1;
                staged.insert(key, next);
            }
            wefton_state_ports::store::AuditedChange::Delete {
                collection,
                id,
                version,
            } => {
                let key = (collection.clone(), id.clone());
                if staged.get(&key).map(|r| r.version) != Some(*version) {
                    return Err(fake_error(ErrorCode::Conflict, "version conflict"));
                }
                staged.remove(&key);
            }
            wefton_state_ports::store::AuditedChange::Fence { .. } => {
                return Err(fake_error(
                    ErrorCode::InvalidInput,
                    "fence unsupported in commit_batch",
                ));
            }
        }
    }
    *records = staged;
    Ok(())
}
