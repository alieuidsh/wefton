use super::{AUDIT_HISTORY_UNAVAILABLE, AuditLog, audit_io_error, integrity, parent};
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[cfg(test)]
thread_local! {
    static HISTORY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn reset_history_reads() {
    HISTORY_READS.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn history_reads() -> usize {
    HISTORY_READS.with(|count| count.get())
}

#[cfg(test)]
fn count_history_read() {
    HISTORY_READS.with(|count| count.set(count.get() + 1));
}

pub(super) fn check_layout(log: &AuditLog) -> Result<(), WeftonError> {
    let dir = parent(log)?;
    let manifest = super::audit_segments::load(log)?;
    for (index, entry) in std::fs::read_dir(dir)
        .map_err(|_| audit_io_error("audit_read_failed"))?
        .enumerate()
    {
        if index >= 100_000 {
            return Err(audit_io_error(AUDIT_HISTORY_UNAVAILABLE));
        }
        let entry = entry.map_err(|_| audit_io_error("audit_read_failed"))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (name.starts_with("audit-")
            && (name.ends_with(".jsonl") || name.ends_with(".log"))
            && entry.path() != log._options.file)
            || name.ends_with(".gz")
        {
            return Err(audit_io_error(AUDIT_HISTORY_UNAVAILABLE));
        }
    }
    let segments_dir = super::audit_segments::segment_dir(log)?;
    match std::fs::read_dir(segments_dir) {
        Ok(entries) => {
            for (index, entry) in entries.enumerate() {
                if index >= 100_000 {
                    return Err(audit_io_error(AUDIT_HISTORY_UNAVAILABLE));
                }
                let entry = entry.map_err(|_| audit_io_error("audit_read_failed"))?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !manifest.segments.iter().any(|segment| segment.name == name)
                    && !super::audit_segments::pending_name(&manifest, &name)
                {
                    return Err(audit_io_error(AUDIT_HISTORY_UNAVAILABLE));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    }
    let archive = dir.join("audit-archive");
    match std::fs::read_dir(archive) {
        Ok(mut entries) => {
            if entries
                .next()
                .transpose()
                .map_err(|_| audit_io_error("audit_read_failed"))?
                .is_some()
            {
                return Err(audit_io_error(AUDIT_HISTORY_UNAVAILABLE));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    }
    Ok(())
}

pub(super) fn history(
    log: &AuditLog,
    on_read: &mut dyn FnMut(u64),
) -> Result<Vec<JsonValue>, WeftonError> {
    #[cfg(test)]
    count_history_read();
    check_layout(log)?;
    let manifest = super::audit_segments::load(log)?;
    let mut previous = manifest.hash;
    let mut sequence = manifest.seq;
    let mut records = Vec::new();
    for segment in &manifest.segments {
        let bytes = std::fs::read(super::audit_segments::segment_dir(log)?.join(&segment.name))
            .map_err(|_| audit_io_error("audit_read_failed"))?;
        on_read(bytes.len() as u64);
        if bytes.len() as u64 != segment.bytes {
            return Err(integrity("audit_link_mismatch"));
        }
        super::audit_segments::scan(&bytes, &mut sequence, &mut previous, &mut records)?;
        if sequence != segment.last || previous != segment.hash {
            return Err(integrity("audit_link_mismatch"));
        }
    }
    let bytes = match std::fs::read(&log._options.file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if manifest.segments.is_empty()
                && manifest.seq == 0
                && log._options.file.file_name()
                    == Some(std::ffi::OsStr::new(wefton_foundation::AUDIT_LOG_FILE))
            {
                match std::fs::read(parent(log)?.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE)) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    Err(_) => return Err(audit_io_error("audit_read_failed")),
                }
            } else {
                Vec::new()
            }
        }
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    };
    on_read(bytes.len() as u64);
    super::audit_segments::scan_active(&bytes, &mut sequence, &mut previous, &mut records)?;
    Ok(records)
}

pub(super) fn migrate_legacy(log: &AuditLog) -> Result<(), WeftonError> {
    use std::io::Write;
    if log._options.file.file_name()
        != Some(std::ffi::OsStr::new(wefton_foundation::AUDIT_LOG_FILE))
    {
        return Ok(());
    }
    let manifest = super::audit_segments::load(log)?;
    if !manifest.segments.is_empty() || manifest.seq != 0 {
        return Ok(());
    }
    match std::fs::metadata(&log._options.file) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    }
    let bytes = match std::fs::read(parent(log)?.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    };
    let temporary = parent(log)?.join(format!(".audit-migrate-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| audit_io_error("audit_open_failed"))?;
    let result = (|| {
        file.write_all(&bytes)
            .map_err(|_| audit_io_error("audit_write_unconfirmed"))?;
        file.sync_all()
            .map_err(|_| audit_io_error("audit_sync_unconfirmed"))?;
        std::fs::hard_link(&temporary, &log._options.file)
            .map_err(|_| audit_io_error("audit_write_unconfirmed"))?;
        super::sync_directory(parent(log)?)
    })();
    drop(file);
    let cleanup =
        std::fs::remove_file(temporary).map_err(|_| audit_io_error("audit_write_unconfirmed"));
    result.and(cleanup)
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use wefton_state_ports::audit::sanitize_audit_event;

    #[test]
    fn public_append_refuses_unreadable_active_history() {
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("audit.jsonl");
        assert_eq!(std::fs::create_dir_all(&path).map_err(|e| e.kind()), Ok(()));
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String("audit.obligation/61".to_string()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let error = match log.append(&event, &mut |_| {}) {
            Err(error) => error,
            Ok(record) => panic!("unreadable history accepted: {record:?}"),
        };
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "audit I/O failed");
        assert_eq!(error.details.len(), 1);
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_read_failed")
        );
        assert!(path.is_dir());
        assert_eq!(temp.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn public_keyed_append_refuses_duplicate_existing_key() {
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("audit.jsonl");
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String("audit.obligation/61".to_string()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let faults = Faults {
            before_write: false,
            after_write: false,
        };
        let mut index = Index::refreshed(&log, &mut |_| {}).unwrap();
        let first = match write_record(&log, &event, &mut index, UNIX_EPOCH, faults) {
            Ok(record) => record,
            Err(error) => panic!("first writer: {error:?}"),
        };
        assert_eq!(first.seq, 1);
        let second = match write_record(&log, &event, &mut index, UNIX_EPOCH, faults) {
            Ok(record) => record,
            Err(error) => panic!("second writer: {error:?}"),
        };
        assert_eq!(second.seq, 2);
        assert_eq!(second.prev_hash, first.hash);
        let before = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };
        let error = match log.append(&event, &mut |_| {}) {
            Err(error) => error,
            Ok(record) => panic!("duplicate accepted: {record:?}"),
        };
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(error.message, "audit history invalid");
        assert_eq!(error.details.len(), 1);
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_key_collision")
        );
        assert_eq!(std::fs::read(&path).ok(), Some(before));
        assert_eq!(temp.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn public_keyed_append_refuses_conflicts_and_broken_history() {
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("audit.jsonl");
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String("audit.obligation/61".to_string()),
        )]));
        let make = |action: &str| match sanitize_audit_event(
            "human",
            action,
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let event = make("first");
        let first = match log.append(&event, &mut |_| {}) {
            Ok(record) => record,
            Err(error) => panic!("append: {error:?}"),
        };
        let before = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };
        let again = match log.append(&event, &mut |_| {}) {
            Ok(record) => record,
            Err(error) => panic!("confirm: {error:?}"),
        };
        assert_eq!(again.seq, first.seq);
        assert_eq!(again.ts, first.ts);
        assert_eq!(again.actor, first.actor);
        assert_eq!(again.action, first.action);
        assert!(matches!(again.scope, JsonValue::Null));
        assert!(matches!(again.correlation_id, JsonValue::Null));
        let JsonValue::Object(ref data) = again.data else {
            panic!("data is not an object")
        };
        assert_eq!(data.len(), 1);
        assert!(
            matches!(data.get("outboxKey"), Some(JsonValue::String(key)) if key == "audit.obligation/61")
        );
        assert_eq!(again.prev_hash, first.prev_hash);
        assert_eq!(again.hash, first.hash);
        assert_eq!(std::fs::read(&path).ok(), Some(before.clone()));
        let error = match log.append(&make("different"), &mut |_| {}) {
            Err(error) => error,
            Ok(record) => panic!("conflict accepted: {record:?}"),
        };
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(error.message, "audit history invalid");
        assert_eq!(error.details.len(), 1);
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_key_collision")
        );
        assert_eq!(std::fs::read(&path).ok(), Some(before));
        assert_eq!(
            std::fs::write(&path, b"broken").map_err(|e| e.kind()),
            Ok(())
        );
        let error = match log.append(&event, &mut |_| {}) {
            Err(error) => error,
            Ok(record) => panic!("broken history accepted: {record:?}"),
        };
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(error.message, "audit history invalid");
        assert_eq!(error.details.len(), 1);
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_partial_line")
        );
        assert_eq!(
            std::fs::read(&path).ok().as_deref(),
            Some(b"broken".as_slice())
        );
        assert_eq!(temp.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn torn_tail_is_truncated_and_append_recovers() {
        use std::io::Write as _;
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("audit.jsonl");
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let make = |key: &str| {
            let data = JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.to_string()),
            )]));
            match sanitize_audit_event(
                "human",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                Ok(event) => event,
                Err(error) => panic!("sanitize: {error:?}"),
            }
        };
        let first = match log.append(&make("audit.obligation/torn1"), &mut |_| {}) {
            Ok(record) => record,
            Err(error) => panic!("first append: {error:?}"),
        };
        assert_eq!(first.seq, 1);
        // Simulate a kill / disk-full in the middle of the next append.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"action\":\"test\",\"seq\":2,\"prev_ha")
            .unwrap();
        drop(file);
        let second = match log.append(&make("audit.obligation/torn2"), &mut |_| {}) {
            Ok(record) => record,
            Err(error) => panic!("append after torn tail: {error:?}"),
        };
        assert_eq!(second.seq, 2);
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.ends_with(b"\n"));
        let rows = match history(&log, &mut |_| {}) {
            Ok(rows) => rows,
            Err(error) => panic!("history after recovery: {error:?}"),
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(temp.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn append_with_a_violated_layout_leaves_a_torn_tail_untouched() {
        use std::io::Write as _;
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("audit.jsonl");
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let make = |key: &str| {
            let data = JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.to_string()),
            )]));
            match sanitize_audit_event(
                "human",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                Ok(event) => event,
                Err(error) => panic!("sanitize: {error:?}"),
            }
        };
        log.append(&make("audit.obligation/kept1"), &mut |_| {})
            .unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"seq\":2,\"partial")
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        // A stray sealed-looking file violates the audit directory layout.
        std::fs::write(dir.join("audit-stray.jsonl"), b"{}\n").unwrap();
        let refused = log.append(&make("audit.obligation/kept2"), &mut |_| {});
        assert!(
            matches!(&refused, Err(error) if error.details.get("reason") == Some(&JsonValue::String("audit_history_unavailable".into()))),
            "a violated layout must be refused: {refused:?}"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "a refused append must not truncate the log first"
        );
    }

    #[test]
    fn batch_confirmation_and_faults() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let log = open_audit_log(AuditLogOptions {
            file: dir.join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let make = |key: &str, action: &str| {
            let data = JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.to_string()),
            )]));
            match sanitize_audit_event(
                "human",
                action,
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                Ok(event) => event,
                Err(error) => panic!("sanitize: {error:?}"),
            }
        };
        let first = "audit.obligation/6531".to_string();
        let second = "audit.obligation/6532".to_string();
        let events = vec![
            (first.clone(), make(&first, "first")),
            (second.clone(), make(&second, "second")),
        ];
        let failed = keyed_batch_with(
            &log,
            &events,
            Faults {
                before_write: true,
                after_write: false,
            },
        );
        assert!(matches!(failed, Err(KeyedAppendError::Refused(error))
            if error == audit_io_error("audit_write_failed")));
        assert_eq!(
            std::fs::read(&log._options.file)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        let result = match append_keyed_batch(&log, &events) {
            Ok(value) => value,
            Err(error) => panic!("batch: {error:?}"),
        };
        assert_eq!(result, vec![1, 2]);
        let before = match std::fs::read(&log._options.file) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };
        let confirmed = match confirm_keyed_batch(&log, &events) {
            Ok(value) => value,
            Err(error) => panic!("confirm: {error:?}"),
        };
        assert_eq!(confirmed, vec![1, 2]);
        assert_eq!(std::fs::read(&log._options.file).ok(), Some(before.clone()));
        let conflict = vec![(first.clone(), make(&first, "different"))];
        assert!(matches!(confirm_keyed_batch(&log, &conflict),
            Err(KeyedAppendError::Refused(error)) if error == integrity("audit_key_collision")));
        assert_eq!(std::fs::read(&log._options.file).ok(), Some(before.clone()));
        let original =
            match wefton_state_ports::audit::AuditPort::append(&log, &events[0].1, &mut |_| {}) {
                Ok(record) => record,
                Err(error) => panic!("public confirmation: {error:?}"),
            };
        assert_eq!(original.seq, 1);
        assert_eq!(original.action, "first");
        assert_eq!(original.prev_hash, genesis_hash());
        assert_eq!(std::fs::read(&log._options.file).ok(), Some(before));
        let third = "audit.obligation/6533".to_string();
        let third_event = vec![(third.clone(), make(&third, "third"))];
        let failed = keyed_batch_with(
            &log,
            &third_event,
            Faults {
                before_write: false,
                after_write: true,
            },
        );
        assert!(matches!(failed, Err(KeyedAppendError::Ambiguous(error))
            if error == audit_io_error("audit_sync_unconfirmed")));
        assert_eq!(key_is_appended(&log, &third), Ok(true));
        assert_eq!(
            std::fs::remove_file(&log._options.file).map_err(|e| e.kind()),
            Ok(())
        );
        let mut lock_name = log._options.file.as_os_str().to_os_string();
        lock_name.push(".lock");
        assert_eq!(
            std::fs::remove_file(lock_name).map_err(|e| e.kind()),
            Ok(())
        );
        assert!(dir.read_dir().unwrap().all(|entry| {
            let name = entry.unwrap().file_name();
            name.to_string_lossy().starts_with("audit-index.db")
        }));
        temp.close().unwrap();
    }

    #[test]
    fn keyed_faults_and_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let log = open_audit_log(AuditLogOptions {
            file: dir.join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String("audit.obligation/6531".to_string()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(value) => value,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let failure = write_record(
            &log,
            &event,
            &mut Index::refreshed(&log, &mut |_| {}).unwrap(),
            UNIX_EPOCH,
            Faults {
                before_write: true,
                after_write: false,
            },
        );
        assert!(matches!(failure, Err(KeyedAppendError::Refused(error))
            if error == audit_io_error("audit_write_failed")));
        assert_eq!(
            std::fs::read(&log._options.file).err().map(|e| e.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        let failure = write_record(
            &log,
            &event,
            &mut Index::refreshed(&log, &mut |_| {}).unwrap(),
            UNIX_EPOCH,
            Faults {
                before_write: false,
                after_write: true,
            },
        );
        assert!(matches!(failure, Err(KeyedAppendError::Ambiguous(error))
            if error == audit_io_error("audit_sync_unconfirmed")));
        assert_eq!(key_is_appended(&log, "audit.obligation/6531"), Ok(true));
        assert_eq!(key_is_appended(&log, "audit.obligation/6532"), Ok(false));
        let reopened = open_audit_log(log._options.clone());
        assert_eq!(
            key_is_appended(&reopened, "audit.obligation/6531"),
            Ok(true)
        );
        assert_eq!(
            std::fs::remove_file(&log._options.file).map_err(|error| error.kind()),
            Ok(())
        );
        let mut lock_name = log._options.file.as_os_str().to_os_string();
        lock_name.push(".lock");
        assert_eq!(
            std::fs::remove_file(lock_name).map_err(|error| error.kind()),
            Ok(())
        );
        assert!(dir.read_dir().unwrap().all(|entry| {
            let name = entry.unwrap().file_name();
            name.to_string_lossy().starts_with("audit-index.db")
        }));
        temp.close().unwrap();
    }
    #[test]
    fn first_run_history_refusals_and_cap() {
        use wefton_state_ports::audit::AuditPort;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let log = open_audit_log(AuditLogOptions {
            file: dir.join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let make = |key: &str| {
            let data = JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.to_string()),
            )]));
            match sanitize_audit_event(
                "human",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                Ok(value) => value,
                Err(error) => panic!("sanitize: {error:?}"),
            }
        };
        let first = "audit.obligation/6531".to_string();
        let second = "audit.obligation/6532".to_string();
        let events = vec![
            (first.clone(), make(&first)),
            (second.clone(), make(&second)),
        ];
        assert_eq!(
            audit_io_error(AUDIT_HISTORY_UNAVAILABLE),
            WeftonError {
                code: ErrorCode::IoError,
                message: "audit I/O failed".to_string(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("audit_history_unavailable".to_string()),
                )]),
            }
        );
        assert_eq!(
            audit_io_error(AUDIT_SEGMENT_FULL),
            WeftonError {
                code: ErrorCode::IoError,
                message: "audit I/O failed".to_string(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("audit_segment_full".to_string()),
                )]),
            }
        );
        for filename in ["audit-segments.json", "audit-1-2.jsonl.gz"] {
            let path = dir.join(filename);
            assert_eq!(
                std::fs::write(&path, b"fixture").map_err(|e| e.kind()),
                Ok(())
            );
            let expected = audit_io_error(AUDIT_HISTORY_UNAVAILABLE);
            assert_eq!(key_is_appended(&log, &first), Err(expected.clone()));
            assert!(matches!(confirm_keyed_batch(&log, &events),
                Err(KeyedAppendError::Refused(error)) if error == expected));
            assert!(matches!(append_keyed_batch(&log, &events),
                Err(KeyedAppendError::Refused(error)) if error == expected));
            assert_eq!(log.append(&events[0].1, &mut |_| {}), Err(expected));
            let names = match std::fs::read_dir(dir) {
                Ok(entries) => entries
                    .map(|entry| match entry {
                        Ok(entry) => entry.file_name(),
                        Err(error) => panic!("directory entry: {error:?}"),
                    })
                    .collect::<Vec<_>>(),
                Err(error) => panic!("directory: {error:?}"),
            };
            assert!(names.contains(&std::ffi::OsString::from(filename)));
            assert!(names.iter().all(|name| name == filename
                || name == "audit.jsonl.lock"
                || name.to_string_lossy().starts_with("audit-index.db")));
            assert_eq!(std::fs::read(&path).ok(), Some(b"fixture".to_vec()));
            assert_eq!(std::fs::remove_file(path).map_err(|e| e.kind()), Ok(()));
        }
        let ids = match append_keyed_batch(&log, &events) {
            Ok(ids) => ids,
            Err(error) => panic!("append: {error:?}"),
        };
        assert_eq!(ids, vec![1, 2]);
        let bytes = match std::fs::read(&log._options.file) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };
        let rows = match super::history(&log, &mut |_| {}) {
            Ok(rows) => rows,
            Err(error) => panic!("history: {error:?}"),
        };
        let [JsonValue::Object(row1), JsonValue::Object(row2)] = rows.as_slice() else {
            panic!("expected two records");
        };
        assert_eq!(
            row1.get("prev_hash"),
            Some(&JsonValue::String(genesis_hash()))
        );
        assert_eq!(row2.get("prev_hash"), row1.get("hash"));
        assert_eq!(record_key(&rows[0]), Some(first.as_str()));
        assert_eq!(record_key(&rows[1]), Some(second.as_str()));
        let mut capped = log.clone();
        capped._options.max_segment_bytes = bytes.len() as u64;
        let third = "audit.obligation/6533".to_string();
        let ids = append_keyed_batch(&capped, &[(third.clone(), make(&third))]);
        assert!(matches!(ids, Ok(ids) if ids == vec![3]));
        let rows = super::history(&log, &mut |_| {}).expect("rotated history");
        assert_eq!(rows.len(), 3);
        assert_eq!(record_key(&rows[2]), Some(third.as_str()));
        assert_ne!(std::fs::read(&log._options.file).ok(), Some(bytes));
        assert_eq!(temp.close().map_err(|e| e.kind()), Ok(()));
    }
    #[test]
    fn legacy_history_migrates_before_append_and_prefers_active() {
        use wefton_state_ports::audit::AuditPort;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("audit 空 間");
        std::fs::create_dir(&dir).unwrap();
        let options = |name: &str| AuditLogOptions {
            file: dir.join(name),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 5_242_880,
        };
        let old = open_audit_log(options(wefton_foundation::LEGACY_AUDIT_LOG_FILE));
        let event = sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        old.append(&event, &mut |_| {}).unwrap();
        let legacy = std::fs::read(dir.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE)).unwrap();
        let current = open_audit_log(options(wefton_foundation::AUDIT_LOG_FILE));
        assert_eq!(current.read_since(0, &mut |_| {}).unwrap().len(), 1);
        assert_eq!(current.append(&event, &mut |_| {}).unwrap().seq, 2);
        assert_eq!(current.read_since(0, &mut |_| {}).unwrap().len(), 2);
        assert_eq!(
            std::fs::read(dir.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE)).unwrap(),
            legacy
        );
    }

    fn m1_event(key: &str) -> wefton_state_ports::audit::SanitizedAuditEvent {
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.to_string()),
        )]));
        match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        }
    }

    fn m1_events(
        count: u64,
        base: u64,
    ) -> Vec<(String, wefton_state_ports::audit::SanitizedAuditEvent)> {
        (0..count)
            .map(|index| {
                let plain = format!("m1-{base}-{index}");
                let hex: String = plain.bytes().map(|byte| format!("{byte:02x}")).collect();
                let key = format!("audit.obligation/{hex}");
                let event = m1_event(&key);
                (key, event)
            })
            .collect()
    }

    fn m1_dir(name: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("wefton-opt-m1-{name}-"))
            .tempdir()
            .unwrap()
    }

    fn m1_verify(log: &AuditLog, expected: u64) {
        use wefton_state_ports::audit::AuditPort;
        let verification = match log.verify(
            &wefton_state_ports::audit::AuditVerifyOptions {
                active_only: false,
                skip_archive: false,
            },
            &mut |_| {},
        ) {
            Ok(value) => value,
            Err(error) => panic!("verify: {error:?}"),
        };
        assert!(verification.ok);
        assert_eq!(verification.count, expected);
        assert_eq!(verification.broken_at, None);
    }

    struct M1Unused;

    fn m1_unused() -> WeftonError {
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "test adapter unused".to_string(),
            details: BTreeMap::new(),
        }
    }

    impl wefton_state_ports::filesystem::FilesystemPort for M1Unused {
        fn entry_stat(
            &self,
            _: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            Err(m1_unused())
        }
        fn real_path(&self, _: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
            Err(m1_unused())
        }
        fn readable_dir(&self, _: &std::path::Path) -> Result<bool, WeftonError> {
            Err(m1_unused())
        }
        fn checked_path(
            &self,
            _: &std::path::Path,
            _: bool,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
            Err(m1_unused())
        }
        fn acquire(
            &self,
            _: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError>
        {
            Err(m1_unused())
        }
        fn allocate_disposable_copy(
            &self,
            _: &wefton_state_ports::filesystem::AcquisitionRequest,
            _: &std::path::Path,
            _: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
            Err(m1_unused())
        }
    }

    impl wefton_state_ports::credentials::CredentialPort for M1Unused {
        fn save(
            &self,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
            _: &[u8],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<
                wefton_state_ports::credentials::CredentialReference,
            >,
            WeftonError,
        > {
            Err(m1_unused())
        }
        fn acquire(
            &self,
            _: &wefton_state_ports::credentials::CredentialReference,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
        ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError>
        {
            Err(m1_unused())
        }
    }

    fn m1_store(
        name: &str,
        base: u64,
    ) -> (
        tempfile::TempDir,
        crate::st_store::StorageStatePorts,
        AuditLog,
        Vec<wefton_state_ports::store::AuditedChange>,
        Vec<wefton_state_ports::store::AuditObligation>,
    ) {
        let root = m1_dir(name);
        let projects = root.path().join("projects").join("p1");
        assert_eq!(
            std::fs::create_dir_all(root.path().join("locks")).map_err(|e| e.kind()),
            Ok(())
        );
        assert_eq!(
            std::fs::create_dir_all(&projects).map_err(|e| e.kind()),
            Ok(())
        );
        let audit = open_audit_log(AuditLogOptions {
            file: root.path().join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        let ports = crate::st_store::storage_state_ports(
            crate::st_store::open_file_store(crate::st_store::FileStoreOptions {
                dir: projects,
                lock_timeout: Duration::ZERO,
                max_cache_bytes: 0,
            }),
            audit.clone(),
            Box::new(M1Unused),
            Box::new(M1Unused),
        );
        let store_events = m1_events(10, base);
        let changes: Vec<_> = (0..10)
            .map(|index| wefton_state_ports::store::AuditedChange::Insert {
                collection: "tasks".to_string(),
                record: wefton_state_ports::store::InsertRecord {
                    id: format!("t{index}"),
                    fields: BTreeMap::new(),
                },
            })
            .collect();
        let obligations: Vec<_> = store_events
            .iter()
            .map(|(key, event)| wefton_state_ports::store::AuditObligation {
                key: key.clone(),
                after_seq: 0,
                event: event.clone(),
            })
            .collect();
        (root, ports, audit, changes, obligations)
    }

    fn m1_reason(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason.as_str()),
            _ => None,
        }
    }

    #[test]
    fn opt_m1_keyed_batch_reads_no_history() {
        use wefton_state_ports::store::StatePorts;
        let (root, ports, audit, changes, obligations) = m1_store("store", 9100);
        super::reset_history_reads();
        let committed = ports.store().commit_audited(&changes, &obligations);

        assert_eq!(super::history_reads(), 0);
        assert_eq!(
            committed,
            Ok(wefton_state_ports::store::DurableCommit { value: () })
        );
        let rows = match super::history(&audit, &mut |_| {}) {
            Ok(rows) => rows,
            Err(error) => panic!("history: {error:?}"),
        };
        assert_eq!(rows.len(), 10);
        for (index, row) in rows.iter().enumerate() {
            let expected_prev = if index == 0 {
                genesis_hash()
            } else {
                match &rows[index - 1] {
                    JsonValue::Object(prev) => match prev.get("hash") {
                        Some(JsonValue::String(hash)) => hash.clone(),
                        other => panic!("prev hash: {other:?}"),
                    },
                    other => panic!("prev row: {other:?}"),
                }
            };
            let JsonValue::Object(fields) = row else {
                panic!("row is not an object");
            };
            assert_eq!(
                fields.get("prev_hash"),
                Some(&JsonValue::String(expected_prev))
            );
            assert_eq!(
                fields.get("seq"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(index as u64 + 1)))
            );
        }
        assert!(matches!(
            ports.store().get("tasks", "t9"),
            Ok(Some(row)) if row.id == "t9" && row.version == 1
        ));
        m1_verify(&audit, 10);
        assert_eq!(root.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn opt_m1_ambiguous_write_is_found_again() {
        use wefton_state_ports::store::StatePorts;
        let (root, ports, audit, changes, obligations) = m1_store("ambiguous", 9300);
        crate::st_audit_log::arm_audit_sync_fault_on_write(10);
        super::reset_history_reads();
        let failed = ports.store().commit_audited(&changes, &obligations);
        crate::st_audit_log::disarm_audit_sync_fault();
        assert_eq!(super::history_reads(), 0);
        let failed = match failed {
            Err(error) => error,
            Ok(_) => panic!("sync fault accepted"),
        };
        assert_eq!(
            failed.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
        assert_eq!(m1_reason(&failed), Some("audit_pending"));
        assert_eq!(
            failed.details.get("committed"),
            Some(&JsonValue::Bool(true))
        );
        let rows = match super::history(&audit, &mut |_| {}) {
            Ok(rows) => rows,
            Err(error) => panic!("history: {error:?}"),
        };
        assert_eq!(rows.len(), 10);
        for (index, obligation) in obligations.iter().enumerate() {
            assert_eq!(record_key(&rows[index]), Some(obligation.key.as_str()));
        }
        assert!(matches!(
            ports.store().get("audit-obligations", &obligations[0].key),
            Ok(Some(_))
        ));
        let before = match std::fs::read(root.path().join("audit.jsonl")) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };
        super::reset_history_reads();
        let retried = ports.store().commit_audited(&changes, &obligations);
        assert_eq!(super::history_reads(), 0);
        let retried = match retried {
            Err(error) => error,
            Ok(_) => panic!("already-appended keys accepted again"),
        };
        assert_eq!(
            retried.code,
            wefton_foundation::core_error::ErrorCode::Conflict
        );
        assert_eq!(m1_reason(&retried), Some("audit_key_collision"));
        assert_eq!(
            std::fs::read(root.path().join("audit.jsonl")).ok(),
            Some(before)
        );
        m1_verify(&audit, 10);
        assert_eq!(root.close().map_err(|e| e.kind()), Ok(()));
    }

    #[test]
    fn opt_m1_dedup_unchanged() {
        use wefton_state_ports::store::StatePorts;
        let (root, ports, audit, changes, obligations) = m1_store("dedup", 9400);

        crate::st_audit_log::arm_audit_sync_fault_on_write(10);
        super::reset_history_reads();
        let first = ports.store().commit_audited(&changes, &obligations);
        crate::st_audit_log::disarm_audit_sync_fault();
        assert_eq!(super::history_reads(), 0);
        let first = match first {
            Err(error) => error,
            Ok(_) => panic!("sync fault accepted"),
        };
        assert_eq!(
            first.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
        assert_eq!(m1_reason(&first), Some("audit_pending"));
        let before = match std::fs::read(root.path().join("audit.jsonl")) {
            Ok(bytes) => bytes,
            Err(error) => panic!("read: {error:?}"),
        };

        super::reset_history_reads();
        let retried = ports.recover_audited(&changes, &obligations);
        assert_eq!(
            retried,
            Ok(wefton_state_ports::store::DurableCommit { value: () })
        );

        // Recovery holds one pinned head through verification and clear.
        assert_eq!(super::history_reads(), 0);
        assert_eq!(
            std::fs::read(root.path().join("audit.jsonl")).ok(),
            Some(before)
        );
        assert!(matches!(
            ports.store().get("audit-obligations", &obligations[0].key),
            Ok(None)
        ));
        let rows = match super::history(&audit, &mut |_| {}) {
            Ok(rows) => rows,
            Err(error) => panic!("history: {error:?}"),
        };
        assert_eq!(rows.len(), 10);
        for (index, obligation) in obligations.iter().enumerate() {
            assert_eq!(record_key(&rows[index]), Some(obligation.key.as_str()));
        }
        m1_verify(&audit, 10);
        assert_eq!(root.close().map_err(|e| e.kind()), Ok(()));
    }
}
