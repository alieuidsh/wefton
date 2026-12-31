use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};

fn held() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

/// A caller-supplied cursor is bounded before it is ever split: longer
/// input is refused without being read past the bound.
const CURSOR_MAX_BYTES: usize = 4096;
/// The error shows at most this many characters of the offending cursor.
const CURSOR_PREVIEW_CHARS: usize = 80;

fn invalid(raw: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String("wait_cursor_invalid".to_string()),
    );
    let preview: String = raw.chars().take(CURSOR_PREVIEW_CHARS).collect();
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("invalid wait cursor / 等待游標無效: {preview}"),
        &details,
        &held(),
    )
}

fn plain_number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.is_ascii() {
        return None;
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if text.len() > 1 && text.starts_with('0') {
        return None;
    }
    text.parse::<u64>().ok()
}

pub fn parse_wait_cursor(
    raw: Option<&str>,
) -> Result<crate::wait_events::WaitCursor, wefton_foundation::core_error::WeftonError> {
    let empty = crate::wait_events::WaitCursor {
        message_seq: None,
        audit_seq: None,
        run_ended_ms: None,
    };
    let Some(raw) = raw else {
        return Ok(empty);
    };
    if raw.len() > CURSOR_MAX_BYTES {
        return Err(invalid(raw));
    }
    if raw.is_empty() || !raw.is_ascii() {
        return Err(invalid(raw));
    }
    if raw.bytes().all(|byte| byte.is_ascii_digit()) {
        let message = plain_number(raw).ok_or_else(|| invalid(raw))?;
        return Ok(crate::wait_events::WaitCursor {
            message_seq: Some(message),
            audit_seq: None,
            run_ended_ms: None,
        });
    }
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 && parts.len() != 4 {
        return Err(invalid(raw));
    }
    let message = parts[0]
        .strip_prefix('m')
        .and_then(plain_number)
        .ok_or_else(|| invalid(raw))?;
    let audit = parts[1]
        .strip_prefix('a')
        .and_then(plain_number)
        .ok_or_else(|| invalid(raw))?;
    let run = parts[2]
        .strip_prefix('r')
        .and_then(plain_number)
        .ok_or_else(|| invalid(raw))?;
    if parts.len() == 4 && !is_open_hash(parts[3]) {
        return Err(invalid(raw));
    }
    Ok(crate::wait_events::WaitCursor {
        message_seq: Some(message),
        audit_seq: Some(audit),
        run_ended_ms: Some(run),
    })
}

/// Whether a fourth cursor part is an open-list hash (`o` + hex). The
/// event scan ignores it; `wait` compares it before waiting.
fn is_open_hash(part: &str) -> bool {
    let Some(hash) = part.strip_prefix('o') else {
        return false;
    };
    !hash.is_empty() && hash.len() <= 32 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The open-list hash a waiter has already been shown, from its cursor.
/// An old cursor carries none: that waiter has been shown nothing.
/// Never fails: an unparsable cursor is the scan's refusal, not a hash.
pub fn cursor_open_hash(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let (_, last) = raw.rsplit_once('.')?;
    if !is_open_hash(last) {
        return None;
    }
    Some(last[1..].to_owned())
}

/// The printed cursor for a wait that carried this open list.
pub fn with_open_hash(cursor: &str, hash: &str) -> String {
    format!("{cursor}.o{hash}")
}

pub fn format_wait_cursor(cursor: &crate::wait_events::WaitCursor) -> String {
    format!(
        "m{}.a{}.r{}",
        cursor.message_seq.unwrap_or(0),
        cursor.audit_seq.unwrap_or(0),
        cursor.run_ended_ms.unwrap_or(0)
    )
}
