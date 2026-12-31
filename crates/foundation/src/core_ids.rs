use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OpaqueId {
    text: String,
}

fn refuse(message: String) -> crate::core_error::WeftonError {
    let (code, details) = (
        crate::core_error::ErrorCode::InvalidInput,
        Default::default(),
    );
    crate::core_error::WeftonError {
        code,
        message,
        details,
    }
}

fn is_hex32(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn new_id(prefix: &str) -> Result<crate::core_ids::OpaqueId, crate::core_error::WeftonError> {
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_lowercase()) {
        return Err(refuse(format!("invalid id prefix: {prefix}")));
    }
    let counter = || ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let half = || std::collections::hash_map::RandomState::new().hash_one(counter());
    let mut bits = (u128::from(half()) << 64) | u128::from(half());
    bits = (bits & !(0xF << 76)) | (0x4 << 76);
    bits = (bits & !(0xC << 60)) | (0x8 << 60);
    Ok(OpaqueId {
        text: format!("{prefix}_{bits:032x}"),
    })
}

pub fn validate_id(value: &str) -> Result<(), crate::core_error::WeftonError> {
    let valid = value.split_once('_').is_some_and(|(prefix, hex)| {
        !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_lowercase()) && is_hex32(hex)
    });
    if valid {
        Ok(())
    } else {
        Err(refuse(format!("invalid id: {value}")))
    }
}

pub fn is_task_id(value: &str) -> bool {
    value.strip_prefix("task_").is_some_and(is_hex32)
}

pub fn id_pattern() -> String {
    "^[a-z]+_[0-9a-f]{32}$".to_string()
}

pub fn task_id_pattern() -> String {
    "^task_[0-9a-f]{32}$".to_string()
}

pub fn opaque_id_text(id: &crate::core_ids::OpaqueId) -> &str {
    &id.text
}
