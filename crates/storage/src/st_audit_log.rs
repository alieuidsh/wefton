#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLogOptions {
    pub file: std::path::PathBuf,
    pub lock_timeout: std::time::Duration,
    pub max_segment_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLog {
    _options: crate::st_audit_log::AuditLogOptions,
}

pub fn open_audit_log(
    _options: crate::st_audit_log::AuditLogOptions,
) -> crate::st_audit_log::AuditLog {
    AuditLog { _options }
}

impl wefton_state_ports::audit::AuditPort for AuditLog {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        read(self, _on_read, |index, on_read| {
            let after = index.tail().seq.saturating_sub(_limit as u64);
            index.since(after, on_read)
        })
        .map(|mut rows| rows.split_off(rows.len().saturating_sub(_limit)))
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        read(self, _on_read, |index, on_read| {
            index.since(_after_seq, on_read)
        })
        .map(|mut rows| {
            rows.retain(|record| record.seq > _after_seq);
            rows
        })
    }
    fn read_actions(
        &self,
        _actions: &[&str],
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        read(self, _on_read, |index, on_read| {
            index.of_actions(_actions, on_read)
        })
        .map(|mut rows| {
            rows.retain(|record| _actions.contains(&record.action.as_str()));
            rows
        })
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        append_one(self, _event, _on_read)
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        audit_verify::verify(self, _options, _on_read)
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "storage_not_in_first_release".to_string(),
                ),
            )]),
        })
    }
}

pub const fn default_audit_max_segment_bytes() -> u64 {
    5_242_880
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSegment {
    pub file: String,
    pub first_seq: u64,
    pub last_seq: u64,
    pub first_prev_hash: String,
    pub last_hash: String,
    pub bytes: u64,
    pub sha256: String,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCheckpoint {
    pub seq: u64,
    pub hash: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditManifest {
    pub version: u32,
    pub segments: Vec<crate::st_audit_log::AuditSegment>,
    pub checkpoint: Option<crate::st_audit_log::AuditCheckpoint>,
}

fn deferred_storage() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    }
}

pub fn manifest_file_name() -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn archive_dir_name() -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn segment_file_name(
    _first_seq: u64,
    _last_seq: u64,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn checked_segment_path(
    _dir: &std::path::Path,
    _file: &str,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    })
}

pub fn genesis_hash() -> String {
    "0".repeat(64)
}

/// What one `checkpoint_audit_index` call found below a data folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditIndexCheckpoint {
    pub checkpointed: bool,
    pub busy: bool,
    pub wal_bytes_before: u64,
    pub wal_bytes_after: u64,
}

/// Fold `audit-index.db-wal` back into `audit-index.db` below `dir`, so the
/// sidecar stays bounded between index rebuilds. Serialize with index readers
/// and rebuilds just like the other users of this connection.
pub fn checkpoint_audit_index(
    dir: &std::path::Path,
) -> Result<AuditIndexCheckpoint, wefton_foundation::core_error::WeftonError> {
    let log = open_audit_log(AuditLogOptions {
        file: dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: std::time::Duration::from_secs(2),
        max_segment_bytes: default_audit_max_segment_bytes(),
    });
    let _guard = lock(&log)?;
    audit_index::checkpoint_file(dir)
}

pub fn canonical_json(_value: &wefton_foundation::core_error::JsonValue) -> String {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    fn string(value: &str, output: &mut String) {
        output.push('"');
        for ch in value.chars() {
            match ch {
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                '\u{8}' => output.push_str("\\b"),
                '\u{c}' => output.push_str("\\f"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                c if c < ' ' => output.push_str(&format!("\\u{:04x}", c as u32)),
                c => output.push(c),
            }
        }
        output.push('"');
    }
    fn write(value: &JsonValue, output: &mut String) {
        match value {
            JsonValue::Null => output.push_str("null"),
            JsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            JsonValue::Number(JsonNumber::Signed(value)) => output.push_str(&value.to_string()),
            JsonValue::Number(JsonNumber::Unsigned(value)) => output.push_str(&value.to_string()),
            JsonValue::Number(JsonNumber::Float(value)) if value.is_finite() => {
                output.push_str(ryu_js::Buffer::new().format(*value));
            }
            JsonValue::Number(JsonNumber::Float(_)) => output.push_str("null"),
            JsonValue::String(value) => string(value, output),
            JsonValue::Array(values) => {
                output.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        output.push(',');
                    }
                    write(value, output);
                }
                output.push(']');
            }
            JsonValue::Object(values) => {
                let mut keys: Vec<_> = values.keys().collect();
                keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                output.push('{');
                for (index, key) in keys.iter().enumerate() {
                    if index != 0 {
                        output.push(',');
                    }
                    string(key, output);
                    output.push(':');
                    write(&values[*key], output);
                }
                output.push('}');
            }
        }
    }
    let mut output = String::new();
    write(_value, &mut output);
    output
}

pub fn record_hash(
    _prev_hash: &str,
    _record_without_hash: &wefton_foundation::core_error::JsonValue,
) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(_prev_hash.as_bytes());
    hash.update(canonical_json(_record_without_hash).as_bytes());
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn append_synced(
    _file: &std::path::Path,
    _line: &[u8],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(_file)
        .map_err(|_| audit_io_error("audit_open_failed"))?;
    // An empty file needs its directory entry synced whether it was just
    // created or was left 0 bytes by a crash before its entry was synced.
    let created = file.metadata().map_or(true, |meta| meta.len() == 0);
    file.write_all(_line)
        .map_err(|_| audit_io_error("audit_write_unconfirmed"))?;
    file.sync_all()
        .map_err(|_| audit_io_error("audit_sync_unconfirmed"))?;
    if created {
        // A newly created file is only durable once its directory entry is.
        sync_parent_directory(_file)?;
    }
    Ok(())
}

/// Fsync the directory holding `_file`. A single-component relative path
/// has an empty parent, which names the current directory.
fn sync_parent_directory(_file: &std::path::Path) -> Result<(), WeftonError> {
    let parent = _file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    sync_directory(parent)
}

pub fn sync_directory(
    _dir: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    #[cfg(test)]
    if FAIL_DIRECTORY_SYNC.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_deref() == Some(_dir) {
            slot.take();
            true
        } else {
            false
        }
    }) {
        return Err(audit_io_error("audit_directory_sync_failed"));
    }
    #[cfg(unix)]
    {
        std::fs::File::open(_dir)
            .and_then(|file| file.sync_all())
            .map_err(|_| audit_io_error("audit_directory_sync_failed"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        options.custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0);
        options
            .open(_dir)
            .and_then(|file| file.sync_all())
            .map_err(|_| audit_io_error("audit_directory_sync_failed"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = _dir;
        Ok(())
    }
}

const AUDIT_ERROR_CODE: wefton_foundation::core_error::ErrorCode =
    wefton_foundation::core_error::ErrorCode::IoError;
const AUDIT_ERROR_MESSAGE: &str = "audit I/O failed";

fn audit_io_error(reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    WeftonError {
        code: AUDIT_ERROR_CODE,
        message: AUDIT_ERROR_MESSAGE.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

use std::collections::BTreeMap;
use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::audit::{AuditRecord, SanitizedAuditEvent, sanitized_audit_event_value};
use wefton_state_ports::store::LockOptions;

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum KeyedAppendError {
    Refused(WeftonError),
    Ambiguous(WeftonError),
}

fn integrity(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "audit history invalid".to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

pub(crate) fn lock(log: &AuditLog) -> Result<crate::st_store::FileLock, WeftonError> {
    lock_for(log, log._options.lock_timeout, None)
}

/// The tail of the audit chain under the caller's lock: `(seq, hash, active_bytes,
/// verified)`. Verified by chaining the active file from the last sealed anchor;
/// only the active file is read, never the sealed history. When the chain itself is
/// broken the backup still goes on as a faithful byte copy and the sealed anchor goes
/// into the cut unverified: proving a broken chain is `audit verify`'s job, and a
/// damaged store must stay backing-up-able. `active_bytes` is the active file's length
/// at the cut: the backup copies exactly that prefix, so records appended after the
/// moment stay out of it.
pub(crate) fn tail_cut(log: &AuditLog) -> Result<(u64, String, u64, bool), WeftonError> {
    // The manifest file was readable moments ago (its payload digest proved it), so
    // a load failure now is content, not I/O: fall back to the genesis anchor,
    // unverified, like for a broken chain below.
    let active_len = std::fs::metadata(&log._options.file)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let Ok(manifest) = audit_segments::load(log) else {
        return Ok((0, genesis_hash(), active_len, false));
    };
    let anchor_seq = manifest.segments.last().map_or(manifest.seq, |s| s.last);
    let anchor_hash = manifest
        .segments
        .last()
        .map_or_else(|| manifest.hash.clone(), |s| s.hash.clone());
    let bytes = match std::fs::read(&log._options.file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return Err(audit_io_error("audit_read_failed")),
    };
    let mut seq = anchor_seq;
    let mut hash = anchor_hash.clone();
    let mut rows = Vec::new();
    match audit_segments::scan_active(&bytes, &mut seq, &mut hash, &mut rows) {
        Ok(_) => Ok((seq, hash, bytes.len() as u64, true)),
        Err(_) => Ok((anchor_seq, anchor_hash, bytes.len() as u64, false)),
    }
}

fn lock_for(
    log: &AuditLog,
    timeout: Duration,
    permit: Option<crate::st_store::WriterTry>,
) -> Result<crate::st_store::FileLock, WeftonError> {
    let timeout = if wefton_state_ports::store::authority_reentry::Level::Barrier.held() {
        Duration::ZERO
    } else {
        timeout
    };
    let mut name = log._options.file.as_os_str().to_os_string();
    name.push(".lock");
    crate::st_store::acquire_absolute(
        &std::path::PathBuf::from(name),
        &LockOptions {
            timeout,
            stale_after: Duration::from_secs(5),
        },
        true,
        permit,
    )
}

fn parent(log: &AuditLog) -> Result<&std::path::Path, WeftonError> {
    log._options
        .file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| audit_io_error("audit_path_invalid"))
}

#[path = "st_audit_writer.rs"]
mod audit_writer;
use audit_writer::{Faults, write_record};

#[path = "st_audit_segments.rs"]
pub mod audit_segments;

#[path = "st_audit_verify.rs"]
mod audit_verify;

#[path = "st_audit_history.rs"]
mod audit_history;
use audit_history::{check_layout, history, migrate_legacy};

#[path = "st_audit_index.rs"]
mod audit_index;
use audit_index::{Index, Tail};

/// What `wanted` finds through the index; the whole log when the index does not fit it.
fn read(
    log: &AuditLog,
    on_read: &mut dyn FnMut(u64),
    wanted: impl FnOnce(&Index, &mut dyn FnMut(u64)) -> Option<Vec<JsonValue>>,
) -> Result<Vec<AuditRecord>, WeftonError> {
    let _guard = lock(log)?;
    check_layout(log)?;
    let found = Index::current(log, on_read)?.and_then(|index| wanted(&index, on_read));
    match found {
        Some(rows) => rows,
        None => history(log, on_read)?,
    }
    .iter()
    .map(stored_record)
    .collect()
}

const AUDIT_HISTORY_UNAVAILABLE: &str = "audit_history_unavailable";
const AUDIT_SEGMENT_FULL: &str = "audit_segment_full";

fn record_key(value: &JsonValue) -> Option<&str> {
    let JsonValue::Object(fields) = value else {
        return None;
    };
    let Some(JsonValue::Object(data)) = fields.get("data") else {
        return None;
    };
    let Some(JsonValue::String(key)) = data.get("outboxKey") else {
        return None;
    };
    Some(key)
}

#[cfg(test)]
pub(crate) fn key_is_appended(log: &AuditLog, key: &str) -> Result<bool, WeftonError> {
    let _guard = lock(log)?;
    Ok(history(log, &mut |_| {})?
        .iter()
        .any(|row| record_key(row) == Some(key)))
}

/// Pins the proved end of the log through the post-commit append.
pub(crate) struct AuditHead<'a> {
    log: &'a AuditLog,
    _guard: crate::st_store::FileLock,
    index: Index,
    pub(crate) tail: u64,
}

fn prepare(log: &AuditLog, on_read: &mut dyn FnMut(u64)) -> Result<Index, WeftonError> {
    migrate_legacy(log)?;
    audit_segments::recover(log)?;
    // Refuse a violated layout before a torn last line can be cut from the log.
    check_layout(log)?;
    Index::refreshed(log, on_read)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_DIRECTORY_SYNC: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    pub(crate) static FAIL_CONFIRM_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sync_log(log: &AuditLog) -> Result<(), WeftonError> {
    #[cfg(test)]
    if FAIL_CONFIRM_SYNC.replace(false) {
        return Err(audit_io_error("audit_sync_unconfirmed"));
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&log._options.file)
        .and_then(|file| file.sync_all())
        .map_err(|_| audit_io_error("audit_sync_unconfirmed"))?;
    sync_directory(parent(log)?)
}

pub(crate) struct AuditReservation<'a>(&'a AuditLog, crate::st_store::FileLock);

pub(crate) fn try_reserve(
    log: &AuditLog,
    permit: Option<crate::st_store::WriterTry>,
) -> Result<AuditReservation<'_>, WeftonError> {
    Ok(AuditReservation(
        log,
        lock_for(log, Duration::ZERO, permit)?,
    ))
}

impl<'a> AuditReservation<'a> {
    pub(crate) fn pin(self) -> Result<AuditHead<'a>, WeftonError> {
        let Self(log, guard) = self;
        let index = prepare(log, &mut |_| {})?;
        if !index.is_empty() {
            sync_log(log)?;
        }
        Ok(AuditHead {
            log,
            _guard: guard,
            tail: index.tail().seq,
            index,
        })
    }
}
impl AuditHead<'_> {
    /// The records with this outbox key; two when the log holds it more than once.
    pub(crate) fn find(&mut self, key: &str) -> Result<Vec<AuditRecord>, WeftonError> {
        self.index.find(key)?.iter().map(stored_record).collect()
    }

    pub(crate) fn confirmed_event(
        &mut self,
        key: &str,
        event: &SanitizedAuditEvent,
        after: u64,
    ) -> Result<Option<u64>, WeftonError> {
        if after > self.tail {
            return Err(integrity("audit_cursor_invalid"));
        }
        match confirmed(&mut self.index, key, event)? {
            Some(row) => match stored_record(&row)?.seq {
                seq if seq <= after => Err(integrity("audit_key_collision")),
                seq => Ok(Some(seq)),
            },
            None => Ok(None),
        }
    }

    pub(crate) fn append(
        self,
        events: &[(String, SanitizedAuditEvent)],
        sync_fault: bool,
    ) -> Result<Vec<u64>, KeyedAppendError> {
        keyed_batch_under_lock(
            self.log,
            events,
            Faults {
                before_write: false,
                after_write: cfg!(test) && sync_fault,
            },
            self.index,
        )
    }
}

pub(crate) fn bound_file(log: &AuditLog) -> &std::path::Path {
    &log._options.file
}

fn wall_now() -> SystemTime {
    SystemTime::now()
}

fn timestamp(now: SystemTime) -> Result<String, WeftonError> {
    let duration = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| audit_io_error("audit_time_invalid"))?;
    let secs =
        i64::try_from(duration.as_secs()).map_err(|_| audit_io_error("audit_time_invalid"))?;
    let days = secs / 86_400;
    let seconds = secs % 86_400;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    if year > 9999 {
        return Err(audit_io_error("audit_time_invalid"));
    }
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        duration.subsec_millis()
    ))
}

fn stored_record(value: &JsonValue) -> Result<AuditRecord, WeftonError> {
    let JsonValue::Object(fields) = value else {
        return Err(integrity("audit_invalid_record"));
    };
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => Ok(value.clone()),
        _ => Err(integrity("audit_invalid_record")),
    };
    let ts = text("ts")?;
    let bytes = ts.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return Err(integrity("audit_invalid_record"));
    }
    let number = |range: std::ops::Range<usize>| -> Result<i64, WeftonError> {
        let slice = &bytes[range];
        if !slice.iter().all(u8::is_ascii_digit) {
            return Err(integrity("audit_invalid_record"));
        }
        Ok(slice
            .iter()
            .fold(0_i64, |n, b| n * 10 + i64::from(b - b'0')))
    };
    let mut year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    let millis = number(20..23)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(integrity("audit_invalid_record"));
    }
    year -= i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let days =
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 1 - 719_468;
    let total = days * 86_400 + hour * 3600 + minute * 60 + second;
    let total = u64::try_from(total).map_err(|_| integrity("audit_invalid_record"))?;
    let time = UNIX_EPOCH
        .checked_add(Duration::from_secs(total) + Duration::from_millis(millis as u64))
        .ok_or_else(|| integrity("audit_invalid_record"))?;
    if timestamp(time)? != ts {
        return Err(integrity("audit_invalid_record"));
    }
    let seq = match fields.get("seq") {
        Some(JsonValue::Number(JsonNumber::Unsigned(seq))) => *seq,
        _ => return Err(integrity("audit_invalid_record")),
    };
    let field = |key: &str| {
        fields
            .get(key)
            .cloned()
            .ok_or_else(|| integrity("audit_invalid_record"))
    };
    Ok(AuditRecord {
        seq,
        ts: time,
        actor: text("actor")?,
        action: text("action")?,
        scope: field("scope")?,
        correlation_id: field("correlation_id")?,
        data: field("data")?,
        prev_hash: text("prev_hash")?,
        hash: text("hash")?,
        raw: value.clone(),
    })
}

fn append_one(
    log: &AuditLog,
    event: &SanitizedAuditEvent,
    on_read: &mut dyn FnMut(u64),
) -> Result<AuditRecord, WeftonError> {
    let _guard = lock(log)?;
    let mut index = prepare(log, on_read)?;
    if let Some(key) = record_key(sanitized_audit_event_value(event))
        && let Some(row) = confirmed(&mut index, key, event)?
    {
        sync_log(log)?;
        return stored_record(&row);
    }
    write_record(
        log,
        event,
        &mut index,
        wall_now(),
        Faults {
            before_write: false,
            after_write: false,
        },
    )
    .map_err(|error| match error {
        KeyedAppendError::Refused(error) | KeyedAppendError::Ambiguous(error) => error,
    })
}

/// The record this event already has in the log. Another event under its key, or two records,
/// is a refusal.
fn confirmed(
    index: &mut Index,
    key: &str,
    event: &SanitizedAuditEvent,
) -> Result<Option<JsonValue>, WeftonError> {
    let mut rows = index.find(key)?;
    match rows.pop() {
        None => Ok(None),
        Some(row) if rows.is_empty() && same_event(&row, event) => Ok(Some(row)),
        Some(_) => Err(integrity("audit_key_collision")),
    }
}

fn same_event(row: &JsonValue, event: &SanitizedAuditEvent) -> bool {
    let (JsonValue::Object(row), JsonValue::Object(event)) =
        (row, sanitized_audit_event_value(event))
    else {
        return false;
    };
    [
        ("actor", "actor"),
        ("action", "action"),
        ("scope", "scope"),
        ("correlation_id", "correlationId"),
        ("data", "data"),
    ]
    .iter()
    .all(
        |(stored, submitted)| match (row.get(*stored), event.get(*submitted)) {
            (Some(stored), Some(submitted)) => canonical_json(stored) == canonical_json(submitted),
            _ => false,
        },
    )
}

#[allow(dead_code)]
pub(crate) fn confirm_keyed_batch(
    log: &AuditLog,
    events: &[(String, SanitizedAuditEvent)],
) -> Result<Vec<u64>, KeyedAppendError> {
    keyed_batch_with(
        log,
        events,
        Faults {
            before_write: false,
            after_write: false,
        },
    )
}

#[cfg(test)]
use confirm_keyed_batch as append_keyed_batch;

#[cfg(test)]
pub(crate) fn arm_audit_sync_fault_on_write(write: usize) {
    audit_writer::arm_sync_fault_on_write(write);
}

#[cfg(test)]
pub(crate) fn disarm_audit_sync_fault() {
    audit_writer::disarm_sync_fault();
}

fn keyed_batch_with(
    log: &AuditLog,
    events: &[(String, SanitizedAuditEvent)],
    faults: Faults,
) -> Result<Vec<u64>, KeyedAppendError> {
    let _guard = lock(log).map_err(KeyedAppendError::Refused)?;
    let index = prepare(log, &mut |_| {}).map_err(KeyedAppendError::Refused)?;
    keyed_batch_under_lock(log, events, faults, index)
}

fn keyed_batch_under_lock(
    log: &AuditLog,
    events: &[(String, SanitizedAuditEvent)],
    faults: Faults,
    mut index: Index,
) -> Result<Vec<u64>, KeyedAppendError> {
    let mut keys = std::collections::BTreeSet::new();
    let mut present = BTreeMap::new();
    for (key, event) in events {
        if record_key(sanitized_audit_event_value(event)) != Some(key.as_str()) || !keys.insert(key)
        {
            return Err(KeyedAppendError::Refused(integrity("audit_key_collision")));
        }
        if let Some(row) = confirmed(&mut index, key, event).map_err(KeyedAppendError::Refused)? {
            let row = stored_record(&row).map_err(KeyedAppendError::Refused)?;
            present.insert(key, row.seq);
        }
    }
    if log._options.max_segment_bytes > 0 {
        let mut seq = index.tail().seq;
        for (key, event) in events {
            if present.contains_key(key) {
                continue;
            }
            seq = seq
                .checked_add(1)
                .ok_or_else(|| KeyedAppendError::Refused(audit_io_error(AUDIT_SEGMENT_FULL)))?;
            let JsonValue::Object(event) = sanitized_audit_event_value(event) else {
                return Err(KeyedAppendError::Refused(integrity("audit_invalid_event")));
            };
            let mut planned = BTreeMap::from([
                (
                    "seq".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(seq)),
                ),
                (
                    "ts".to_string(),
                    JsonValue::String("2000-01-01T00:00:00.000Z".to_string()),
                ),
                ("prev_hash".to_string(), JsonValue::String(genesis_hash())),
                ("hash".to_string(), JsonValue::String(genesis_hash())),
            ]);
            for (source, target) in [
                ("actor", "actor"),
                ("action", "action"),
                ("scope", "scope"),
                ("correlationId", "correlation_id"),
                ("data", "data"),
            ] {
                let value = event
                    .get(source)
                    .cloned()
                    .ok_or_else(|| KeyedAppendError::Refused(integrity("audit_invalid_event")))?;
                planned.insert(target.to_string(), value);
            }
            let bytes = canonical_json(&JsonValue::Object(planned)).len();
            let bytes = u64::try_from(bytes)
                .ok()
                .and_then(|bytes| bytes.checked_add(1))
                .ok_or_else(|| KeyedAppendError::Refused(audit_io_error(AUDIT_SEGMENT_FULL)))?;
            if bytes > log._options.max_segment_bytes {
                return Err(KeyedAppendError::Refused(audit_io_error(
                    AUDIT_SEGMENT_FULL,
                )));
            }
        }
    }
    let mut output = Vec::new();
    for (key, event) in events {
        if let Some(seq) = present.get(key) {
            sync_log(log).map_err(KeyedAppendError::Ambiguous)?;
            output.push(*seq);
            continue;
        }
        let record =
            write_record(log, event, &mut index, wall_now(), faults).map_err(
                |error| match error {
                    KeyedAppendError::Refused(error) if !output.is_empty() => {
                        KeyedAppendError::Ambiguous(error)
                    }
                    other => other,
                },
            )?;
        output.push(record.seq);
    }
    Ok(output)
}

#[cfg(test)]
mod normalization_tests {
    use super::*;
    use wefton_state_ports::audit::sanitize_audit_event;

    #[test]
    fn same_event_accepts_round_tripped_numbers() {
        let data = JsonValue::Object(BTreeMap::from([
            (
                "float".to_string(),
                JsonValue::Number(JsonNumber::Float(1.0)),
            ),
            (
                "signed".to_string(),
                JsonValue::Number(JsonNumber::Signed(2)),
            ),
        ]));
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
        let JsonValue::Object(event_fields) = sanitized_audit_event_value(&event) else {
            panic!("event is not an object");
        };
        let mut row = event_fields.clone();
        let correlation = row.remove("correlationId");
        if let Some(correlation) = correlation {
            row.insert("correlation_id".to_string(), correlation);
        }
        row.insert(
            "data".to_string(),
            JsonValue::Object(BTreeMap::from([
                (
                    "float".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                (
                    "signed".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                ),
            ])),
        );
        assert!(same_event(&JsonValue::Object(row), &event));
    }

    #[test]
    fn append_synced_accepts_a_single_component_relative_path() {
        let name = format!("audit-relpath-{}.log", std::process::id());
        let relative = std::path::PathBuf::from(&name);
        let _ = std::fs::remove_file(&relative);
        let result = append_synced(&relative, b"{\"seq\":1}\n");
        let bytes = std::fs::read(&relative);
        let _ = std::fs::remove_file(&relative);
        result.expect("a relative audit path must append like an absolute one");
        assert_eq!(bytes.unwrap(), b"{\"seq\":1}\n");
    }

    #[test]
    fn append_synced_syncs_the_parent_of_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audit.log");
        FAIL_DIRECTORY_SYNC.with(|slot| *slot.borrow_mut() = Some(dir.path().to_path_buf()));
        let refused = append_synced(&file, b"{\"seq\":1}\n");
        assert!(
            matches!(&refused, Err(error) if error.details.get("reason") == Some(&JsonValue::String("audit_directory_sync_failed".into()))),
            "a new file must sync its parent directory: {refused:?}"
        );
        assert!(
            append_synced(&file, b"{\"seq\":2}\n").is_ok(),
            "the directory sync hook must fire only once"
        );
    }

    #[test]
    fn append_synced_syncs_the_parent_of_a_leftover_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audit.log");
        std::fs::write(&file, b"").unwrap();
        FAIL_DIRECTORY_SYNC.with(|slot| *slot.borrow_mut() = Some(dir.path().to_path_buf()));
        let refused = append_synced(&file, b"{\"seq\":1}\n");
        assert!(
            matches!(&refused, Err(error) if error.details.get("reason") == Some(&JsonValue::String("audit_directory_sync_failed".into()))),
            "a 0-byte file may miss its directory entry and must sync it: {refused:?}"
        );
    }

    #[test]
    fn append_synced_skips_the_parent_sync_once_the_file_holds_data() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audit.log");
        append_synced(&file, b"{\"seq\":1}\n").unwrap();
        FAIL_DIRECTORY_SYNC.with(|slot| *slot.borrow_mut() = Some(dir.path().to_path_buf()));
        assert!(
            append_synced(&file, b"{\"seq\":2}\n").is_ok(),
            "an established file must not re-sync its parent on every append"
        );
        FAIL_DIRECTORY_SYNC.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }
}
