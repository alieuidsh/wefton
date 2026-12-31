use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::disk_guard::{DiskLevel, disk_level, disk_message};

type VolumeReader<'a> = dyn Fn(&Path) -> Result<(u64, u64), WeftonError> + 'a;

pub(crate) fn check(
    reader: &VolumeReader<'_>,
    path: &Path,
    needed: u64,
    limits: &JsonValue,
) -> Result<Option<String>, WeftonError> {
    let (total, free) = reader(path)?;
    if total == 0 || free > total {
        return Err(WeftonError {
            code: ErrorCode::IoError,
            message: "backup volume space unavailable / 無法讀取備份磁碟空間".into(),
            details: Default::default(),
        });
    }
    let after = free.saturating_sub(needed);
    let level = if needed > free {
        DiskLevel::Floor
    } else {
        disk_level(total, after, limits)
    };
    if level == DiskLevel::Ok {
        return Ok(None);
    }
    let message = format!(
        "backup space: needed {needed} bytes, free {free} bytes; {} / 備份空間：需要 {needed} 位元組，可用 {free} 位元組。",
        disk_message(level.clone(), after, total, path, limits)
    );
    if level == DiskLevel::Floor {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message,
            details: [
                ("reason".into(), JsonValue::String("disk_space_low".into())),
                (
                    "neededBytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(needed)),
                ),
                (
                    "freeBytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(free)),
                ),
            ]
            .into(),
        });
    }
    Ok(Some(message))
}
