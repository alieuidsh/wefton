//! A full disk, said in words: which folder, and how much room is needed.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind};
use std::path::Path;

use crate::core_error::{ErrorCode, JsonValue, WeftonError};

/// The reason every full-disk store error carries.
pub const FULL_REASON: &str = "disk_space_low";

/// The sentence a full disk gets, independent of SQLite's own words.
pub fn full_disk_sentence() -> &'static str {
    "the disk is full; free some space and try again / 磁碟已滿；請清出空間後再試"
}

/// A store error for a full disk, with the shared sentence and reason.
pub fn full_disk_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: full_disk_sentence().to_string(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(FULL_REASON.into()))]),
    }
}

/// Maps an `io::Error` that means the disk is full; `None` for any other error.
pub fn from_io(error: &Error) -> Option<WeftonError> {
    match error.kind() {
        ErrorKind::StorageFull => Some(full_disk_error()),
        ErrorKind::QuotaExceeded => Some(WeftonError {
            code: ErrorCode::IoError,
            message: "your disk quota is exhausted. Delete files or request a higher quota and retry / 您的磁碟配額已用完，請刪除檔案或申請提高配額後重試".into(),
            details: BTreeMap::from([("reason".into(), JsonValue::String("storage_quota".into()))]),
        }),
        _ => None,
    }
}

/// The words when `error` means that `folder` has no room left for `needs`
/// bytes; `None` for any other error.
pub fn no_space(error: &Error, folder: &Path, needs: u64) -> Option<String> {
    if !matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    ) {
        return None;
    }
    let folder = folder.display();
    let megabytes = needs.div_ceil(1_000_000).max(1);
    Some(format!(
        "no space left in {folder}: this needs about {megabytes} MB / {folder} 空間不足：約需 {megabytes} MB"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_disk_is_called_one() {
        let folder = Path::new("/data");
        let full = no_space(&ErrorKind::StorageFull.into(), folder, 249_100_000).unwrap();
        assert!(full.contains("no space left in /data: this needs about 250 MB"));
        assert!(full.contains("/data 空間不足：約需 250 MB"));
        assert!(no_space(&ErrorKind::PermissionDenied.into(), folder, 1).is_none());
    }

    #[test]
    fn from_io_names_a_full_disk_by_kind_not_words() {
        let full = from_io(&ErrorKind::StorageFull.into()).unwrap();
        assert_eq!(full.message, full_disk_sentence());
        assert_eq!(
            full.details.get("reason"),
            Some(&JsonValue::String(FULL_REASON.into()))
        );
        assert!(from_io(&Error::other("database or disk is full")).is_none());
    }
}
