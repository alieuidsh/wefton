use std::path::{Path, PathBuf};

use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::default_lock_options;

#[derive(Clone)]
pub struct MessageFailures {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

pub fn message_failures_store(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::msg_failures::MessageFailures {
    MessageFailures {
        _state: state,
        _clock: clock,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageFailureRecord {
    pub count: u32,
    pub reason: Option<String>,
    pub at: Option<std::time::SystemTime>,
}

const FAILURE_DIR: &str = "message-failures";
const OWNER: &str = "wefton-messages-msg-failures";

pub fn message_failures(
    store: &crate::msg_failures::MessageFailures,
    message_id: &str,
) -> Result<crate::msg_failures::MessageFailureRecord, wefton_foundation::core_error::WeftonError> {
    let Some(dir) = open_data_dir(store._state.as_ref())? else {
        return Ok(absent_record());
    };
    Ok(read_record(dir.as_ref(), message_id))
}

pub fn record_message_failure(
    store: &crate::msg_failures::MessageFailures,
    message_id: &str,
    reason: &str,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    let state = store._state.as_ref();
    let Some(dir) = open_data_dir(state)? else {
        return Ok(0);
    };
    let parent = Path::new(FAILURE_DIR);
    if dir.stat(parent)?.is_none() {
        let _ = dir.create_private_directory(parent)?;
    }
    let rel = record_path(message_id);
    let lock_path = PathBuf::from(format!("{rel}.lock"));
    let lock = state
        .store()
        .acquire_file_lock(&lock_path, &default_lock_options())?;
    let before = read_record(dir.as_ref(), message_id).count;
    let next = before.saturating_add(1);
    let body = encode_record(next, reason, store._clock.now());
    let count = if write_record(dir.as_ref(), message_id, &body).is_err() {
        read_record(dir.as_ref(), message_id).count
    } else {
        next
    };
    let _ = lock.release();
    Ok(count)
}

pub fn clear_message_failures(
    store: &crate::msg_failures::MessageFailures,
    message_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(dir) = open_data_dir(store._state.as_ref())? else {
        return Ok(());
    };
    let rel = record_path(message_id);
    let lock_rel = format!("{rel}.lock");
    let Ok(Some(id)) = dir.stat(Path::new(&rel)) else {
        return Ok(());
    };
    match store
        ._state
        .store()
        .acquire_file_lock(Path::new(&lock_rel), &default_lock_options())
    {
        Ok(lock) => {
            if let Ok(Some(live)) = dir.stat(Path::new(&rel))
                && let Ok(owned) = dir.acquire_owned(Path::new(&rel), &live, OWNER)
            {
                let _ = owned.remove();
            }
            remove_lock_file(dir.as_ref(), Path::new(&lock_rel));
            let _ = lock.release();
        }
        Err(_) => {
            if let Ok(owned) = dir.acquire_owned(Path::new(&rel), &id, OWNER) {
                let _ = owned.remove();
            }
        }
    }
    Ok(())
}

/// Clears the retry-failure record for one message. The check fails closed:
/// only a proven-absent record is a no-op, so a read error is never silently
/// accepted as absence during retry cleanup. Both absence shapes of the
/// backend count as absent: `Ok(None)` (missing leaf) and `Err(NotFound)`
/// (a missing parent directory, the never-recorded case).
pub fn clear_retry_failures(store: &MessageFailures, message_id: &str) -> Result<(), WeftonError> {
    let Some(dir) = open_data_dir(store._state.as_ref())? else {
        return Ok(());
    };
    let rel = record_path(message_id);
    match dir.stat(Path::new(&rel)) {
        Ok(None) => return Ok(()),
        Ok(Some(_)) => {}
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound => {
            return Ok(());
        }
        Err(error) => return Err(error),
    }
    let lock = store._state.store().acquire_file_lock(
        &PathBuf::from(format!("{rel}.lock")),
        &default_lock_options(),
    )?;
    let path = Path::new(&rel);
    if let Some(identity) = dir.stat(path)? {
        dir.acquire_owned(path, &identity, OWNER)?.remove()?;
    }
    lock.release()
}

pub const MESSAGE_FAILURE_SWEEP_BOUND: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageFailureLockSweep {
    pub removed: usize,
    pub kept: usize,
    pub truncated: bool,
}

pub fn sweep_message_failure_locks(
    store: &crate::msg_failures::MessageFailures,
) -> Result<crate::msg_failures::MessageFailureLockSweep, wefton_foundation::core_error::WeftonError>
{
    let empty = || crate::msg_failures::MessageFailureLockSweep {
        removed: 0,
        kept: 0,
        truncated: false,
    };
    let Some(dir) = open_data_dir(store._state.as_ref())? else {
        return Ok(empty());
    };
    let parent = Path::new(FAILURE_DIR);
    if dir.stat(parent)?.is_none() {
        return Ok(empty());
    }
    let mut names = dir.list(parent)?;
    names.sort();
    let mut removed = 0_usize;
    let mut kept = 0_usize;
    let mut truncated = false;
    for (index, name) in names.iter().enumerate() {
        if index >= MESSAGE_FAILURE_SWEEP_BOUND {
            truncated = true;
            break;
        }
        let Some(record) = sweep_lock_target(name) else {
            continue;
        };
        let record_rel = format!("{FAILURE_DIR}/{record}");
        let lock_rel = format!("{record_rel}.lock");
        if !matches!(
            dir.stat(Path::new(&lock_rel))?,
            Some(id) if id.kind == EntryKind::File
        ) {
            continue;
        }
        if dir.stat(Path::new(&record_rel))?.is_some() {
            kept += 1;
            continue;
        }
        let try_lock = wefton_state_ports::store::LockOptions {
            timeout: std::time::Duration::ZERO,
            stale_after: default_lock_options().stale_after,
        };
        let lock = match store
            ._state
            .store()
            .acquire_file_lock(Path::new(&lock_rel), &try_lock)
        {
            Ok(lock) => lock,
            Err(_) => {
                kept += 1;
                continue;
            }
        };
        let gone = dir.stat(Path::new(&record_rel))?.is_none();
        let cleaned = if gone {
            remove_lock_file(dir.as_ref(), Path::new(&lock_rel))
        } else {
            false
        };
        let _ = lock.release();
        if gone && cleaned {
            removed += 1;
        } else {
            kept += 1;
        }
    }
    Ok(crate::msg_failures::MessageFailureLockSweep {
        removed,
        kept,
        truncated,
    })
}

fn sweep_lock_target(name: &Path) -> Option<String> {
    if name.components().count() != 1 {
        return None;
    }
    let text = name.to_str()?;
    let record = text.strip_suffix(".lock")?;
    if !record.ends_with(".json") || record.len() <= ".json".len() {
        return None;
    }
    Some(record.to_string())
}

fn remove_lock_file(dir: &dyn FilesystemBoundary, lock_rel: &Path) -> bool {
    let Ok(Some(id)) = dir.stat(lock_rel) else {
        return true;
    };
    if id.kind != EntryKind::File {
        return false;
    }
    let Ok(owned) = dir.acquire_owned(lock_rel, &id, OWNER) else {
        return false;
    };
    let _ = owned.remove();
    matches!(dir.stat(lock_rel), Ok(None))
}

fn absent_record() -> MessageFailureRecord {
    MessageFailureRecord {
        count: 0,
        reason: None,
        at: None,
    }
}

pub(crate) fn open_data_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<Option<Box<dyn FilesystemBoundary>>, WeftonError> {
    let filesystem = state.filesystem();
    let root = filesystem.bound_data_root()?;
    let pinned = filesystem.checked_path(&root, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let Some(id) = pinned.identity() else {
        return Ok(None);
    };
    if !matches!(id.kind, EntryKind::Directory) {
        return Ok(None);
    }
    let boundary = filesystem.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: id,
    })?;
    Ok(Some(boundary))
}

fn storage_name(message_id: &str) -> String {
    let safe = !message_id.is_empty()
        && message_id.len() <= 80
        && message_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if safe {
        message_id.to_string()
    } else {
        let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
        for byte in message_id.bytes() {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
        }
        format!("{hash:032x}")
    }
}

fn record_path(message_id: &str) -> String {
    format!("{FAILURE_DIR}/{}.json", storage_name(message_id))
}

fn read_record(dir: &dyn FilesystemBoundary, message_id: &str) -> MessageFailureRecord {
    let rel = record_path(message_id);
    let Ok(bytes) = dir.read(Path::new(&rel)) else {
        return absent_record();
    };
    decode_record(&bytes)
}

fn decode_record(bytes: &[u8]) -> MessageFailureRecord {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return absent_record();
    };
    let Some(count) = field_u32(text, "count") else {
        return absent_record();
    };
    let reason = field_str(text, "reason");
    MessageFailureRecord {
        count,
        reason,
        at: field_str(text, "at").and_then(|value| decode_time(&value)),
    }
}

fn encode_record(count: u32, reason: &str, at: std::time::SystemTime) -> Vec<u8> {
    let mut out = format!(r#"{{"count":{count},"reason":""#);
    json_escape(reason, &mut out);
    out.push('"');
    match crate::msg_send::message_time::format_time(at) {
        Some(value) => out.push_str(&format!(r#","at":"{value}"}}"#)),
        None => out.push_str(r#","at":null}"#),
    }
    out.into_bytes()
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

fn days_from_civil(mut year: i64, month: i64, day: i64) -> i64 {
    if month <= 2 {
        year -= 1;
    }
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn decode_time(value: &str) -> Option<std::time::SystemTime> {
    let bytes = value.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return None;
    }
    let number = |start: usize, end: usize| -> Option<i64> {
        let digits = &bytes[start..end];
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(
            digits
                .iter()
                .fold(0_i64, |n, digit| n * 10 + i64::from(digit - b'0')),
        )
    };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let millis = number(20, 23)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    let timestamp =
        days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis;
    let duration = std::time::Duration::from_millis(timestamp.unsigned_abs());
    if timestamp < 0 {
        std::time::UNIX_EPOCH.checked_sub(duration)
    } else {
        std::time::UNIX_EPOCH.checked_add(duration)
    }
}

fn json_escape(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
}

fn write_record(
    dir: &dyn FilesystemBoundary,
    message_id: &str,
    bytes: &[u8],
) -> Result<(), WeftonError> {
    let rel = record_path(message_id);
    match dir.stat(Path::new(&rel))? {
        Some(id) => {
            let mut owned = dir.acquire_owned(Path::new(&rel), &id, OWNER)?;
            owned.write(bytes, 0o600)
        }
        None => {
            let _ = dir.create_file(Path::new(&rel), bytes, 0o600)?;
            Ok(())
        }
    }
}

fn field_key<'a>(text: &'a str, key: &'a str) -> Option<&'a str> {
    let needle = format!("\"{key}\":");
    let start = text.find(&needle)? + needle.len();
    Some(text[start..].trim_start())
}

fn field_u32(text: &str, key: &str) -> Option<u32> {
    let rest = field_key(text, key)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn field_str(text: &str, key: &str) -> Option<String> {
    let rest = field_key(text, key)?;
    if rest.starts_with("null") {
        return None;
    }
    if rest.as_bytes().first() != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest.chars().skip(1);
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000c}'),
                'u' => {
                    let mut value = 0_u32;
                    for _ in 0..4 {
                        value = value * 16 + chars.next()?.to_digit(16)?;
                    }
                    if (0xd800..=0xdbff).contains(&value) {
                        if chars.next()? != '\\' || chars.next()? != 'u' {
                            return None;
                        }
                        let mut low = 0_u32;
                        for _ in 0..4 {
                            low = low * 16 + chars.next()?.to_digit(16)?;
                        }
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return None;
                        }
                        value = 0x10000 + ((value - 0xd800) << 10) + low - 0xdc00;
                    }
                    out.push(char::from_u32(value)?);
                }
                _ => return None,
            },
            c if c < ' ' => return None,
            c => out.push(c),
        }
    }
    None
}
