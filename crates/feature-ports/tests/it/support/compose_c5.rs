use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(crate) type R<T> = Result<T, WeftonError>;

pub(crate) fn mock_err(tr: &str, method: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("mock {tr}::{method}"),
        details: BTreeMap::new(),
    }
}

pub(crate) fn err_of<T>(r: R<T>) -> WeftonError {
    r.err().unwrap_or_else(|| panic!("expected an Err, got Ok"))
}

pub(crate) fn assert_named(e: &WeftonError, code: ErrorCode, slot: &str) {
    assert_eq!(e.code, code, "code for slot {slot}");
    let flat = e.message.to_lowercase().replace(['_', ' '], "");
    assert!(
        flat.contains(&slot.to_lowercase()),
        "message {:?} does not name slot {slot}",
        e.message
    );
}
