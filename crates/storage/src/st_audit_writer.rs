use super::*;

#[derive(Clone, Copy)]
pub(super) struct Faults {
    pub(super) before_write: bool,
    pub(super) after_write: bool,
}

#[cfg(test)]
thread_local! {
    static SYNC_FAULT_ON_WRITE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn arm_sync_fault_on_write(write: usize) {
    SYNC_FAULT_ON_WRITE.with(|fault| fault.set(Some(write)));
}

#[cfg(test)]
pub(super) fn disarm_sync_fault() {
    SYNC_FAULT_ON_WRITE.with(|fault| fault.set(None));
}

#[cfg(test)]
fn take_sync_fault() -> bool {
    SYNC_FAULT_ON_WRITE.with(|fault| match fault.get() {
        Some(1) => {
            fault.set(None);
            true
        }
        Some(write) => {
            fault.set(Some(write - 1));
            false
        }
        None => false,
    })
}

pub(super) fn write_record(
    log: &AuditLog,
    event: &SanitizedAuditEvent,
    index: &mut Index,
    now: SystemTime,
    faults: Faults,
) -> Result<AuditRecord, KeyedAppendError> {
    let JsonValue::Object(event_fields) = sanitized_audit_event_value(event) else {
        return Err(KeyedAppendError::Refused(integrity("audit_invalid_event")));
    };
    let get_string = |name: &str| match event_fields.get(name) {
        Some(JsonValue::String(value)) => Ok(value.clone()),
        _ => Err(KeyedAppendError::Refused(integrity("audit_invalid_event"))),
    };
    let get_value = |name: &str| {
        event_fields
            .get(name)
            .cloned()
            .ok_or_else(|| KeyedAppendError::Refused(integrity("audit_invalid_event")))
    };
    let Tail {
        seq,
        hash: prev_hash,
    } = index.tail().clone();
    let seq = seq
        .checked_add(1)
        .ok_or_else(|| KeyedAppendError::Refused(integrity("audit_invalid_record")))?;
    let actor = get_string("actor")?;
    let action = get_string("action")?;
    let scope = get_value("scope")?;
    let correlation_id = get_value("correlationId")?;
    let data = get_value("data")?;
    let ts = timestamp(now).map_err(KeyedAppendError::Refused)?;
    let mut fields = BTreeMap::from([
        (
            "seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(seq)),
        ),
        ("ts".to_string(), JsonValue::String(ts)),
        ("actor".to_string(), JsonValue::String(actor.clone())),
        ("action".to_string(), JsonValue::String(action.clone())),
        ("scope".to_string(), scope.clone()),
        ("correlation_id".to_string(), correlation_id.clone()),
        ("data".to_string(), data.clone()),
        (
            "prev_hash".to_string(),
            JsonValue::String(prev_hash.clone()),
        ),
    ]);
    let hash = record_hash(&prev_hash, &JsonValue::Object(fields.clone()));
    fields.insert("hash".to_string(), JsonValue::String(hash.clone()));
    let line = format!("{}\n", canonical_json(&JsonValue::Object(fields)));
    let size = match std::fs::metadata(&log._options.file) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => {
            return Err(KeyedAppendError::Refused(audit_io_error(
                "audit_read_failed",
            )));
        }
    };
    let line_size = u64::try_from(line.len())
        .map_err(|_| KeyedAppendError::Refused(audit_io_error(AUDIT_SEGMENT_FULL)))?;
    if log._options.max_segment_bytes > 0 && line_size > log._options.max_segment_bytes {
        return Err(KeyedAppendError::Refused(audit_io_error(
            AUDIT_SEGMENT_FULL,
        )));
    }
    if log._options.max_segment_bytes > 0
        && size
            .checked_add(line_size)
            .is_none_or(|total| total > log._options.max_segment_bytes)
    {
        audit_segments::rotate(log, index.tail()).map_err(KeyedAppendError::Refused)?;
    }
    if faults.before_write {
        return Err(KeyedAppendError::Refused(audit_io_error(
            "audit_write_failed",
        )));
    }
    let created = size == 0;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&log._options.file)
        .map_err(|_| KeyedAppendError::Refused(audit_io_error("audit_open_failed")))?;
    file.write_all(line.as_bytes())
        .map_err(|_| KeyedAppendError::Ambiguous(audit_io_error("audit_write_unconfirmed")))?;
    #[cfg(test)]
    let sync_fault = take_sync_fault();
    #[cfg(not(test))]
    let sync_fault = false;
    if faults.after_write || sync_fault {
        return Err(KeyedAppendError::Ambiguous(audit_io_error(
            "audit_sync_unconfirmed",
        )));
    }
    file.sync_all()
        .map_err(|_| KeyedAppendError::Ambiguous(audit_io_error("audit_sync_unconfirmed")))?;
    if created {
        sync_directory(parent(log).map_err(KeyedAppendError::Ambiguous)?)
            .map_err(KeyedAppendError::Ambiguous)?;
    }
    let raw = crate::st_state_files::parse_json_text(line.trim_end())
        .map_err(|_| KeyedAppendError::Ambiguous(integrity("audit_invalid_record")))?;
    let record = stored_record(&raw).map_err(KeyedAppendError::Ambiguous)?;
    index.wrote(&record);
    Ok(record)
}
