use super::TaskLifecycle;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) fn path_refuse(
    code: ErrorCode,
    reason: &str,
    en: &str,
    zh: &str,
    blocker: Option<&str>,
) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    if let Some(id) = blocker
        && wefton_foundation::core_ids::is_task_id(id)
    {
        details.insert(
            "blockerTaskId".to_string(),
            JsonValue::String(id.to_string()),
        );
    }
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details,
    }
}

pub(super) fn stored_declared_paths(
    fields: &BTreeMap<String, JsonValue>,
) -> Result<Option<Vec<String>>, WeftonError> {
    let Some(value) = fields.get("declaredPaths") else {
        return Ok(None);
    };
    if matches!(value, JsonValue::Null) {
        return Ok(None);
    }
    let JsonValue::Array(items) = value else {
        return Err(path_refuse(
            ErrorCode::Conflict,
            "dispatch_paths_unverifiable",
            "stored write paths cannot be verified",
            "已儲存的寫入路徑無法驗證",
            None,
        ));
    };
    if items.len() > wefton_task_rules::task_paths::DISPATCH_PATHS_MAX {
        return Err(path_refuse(
            ErrorCode::Conflict,
            "dispatch_paths_unverifiable",
            "stored write paths exceed the cap",
            "已儲存的寫入路徑超過上限",
            None,
        ));
    }
    let mut paths = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::String(path) = item else {
            return Err(path_refuse(
                ErrorCode::Conflict,
                "dispatch_paths_unverifiable",
                "stored write paths are malformed",
                "已儲存的寫入路徑格式錯誤",
                None,
            ));
        };
        if path.chars().count() > wefton_task_rules::task_paths::DISPATCH_PATH_CHARS_MAX {
            return Err(path_refuse(
                ErrorCode::Conflict,
                "dispatch_paths_unverifiable",
                "stored write paths are malformed",
                "已儲存的寫入路徑格式錯誤",
                None,
            ));
        }
        paths.push(path.clone());
    }
    Ok(Some(paths))
}

/// The declared write set, normalised. Two tasks at work at once are the
/// ordinary case, declared or not: a conflict shows when the integrator
/// replays the work onto main, and goes back to the worker.
pub(super) fn normalized_declared_paths(
    incoming_paths: Option<&[String]>,
) -> Result<Option<Vec<String>>, WeftonError> {
    use wefton_task_rules::task_paths::normalize_declared;
    match incoming_paths {
        Some(paths) if !paths.is_empty() => normalize_declared(paths).map(Some).map_err(|err| {
            path_refuse(
                ErrorCode::InvalidInput,
                err.reason(),
                "declared write paths are invalid",
                "宣告的寫入路徑無效",
                None,
            )
        }),
        _ => Ok(None),
    }
}

/// Record the launch-scoped write set on a freshly created task so the
/// dispatch overlap guard can verify it precisely at delegation time.
/// Called once between creation and delegation; delegation re-normalizes.
pub(super) fn set_declared_paths(
    tasks: &TaskLifecycle,
    task_id: &str,
    paths: &[String],
) -> Result<(), WeftonError> {
    use wefton_task_rules::task_paths::normalize_declared;
    let normalized = normalize_declared(paths).map_err(|err| {
        path_refuse(
            ErrorCode::InvalidInput,
            err.reason(),
            "declared write paths are invalid",
            "宣告的寫入路徑無效",
            None,
        )
    })?;
    let stored = super::codec::load_stored(tasks, task_id)?;
    let project = super::codec::decode_record(&stored)?.project_id;
    let _lock = super::flow::project_lock(tasks, &project)?;
    let stored = super::codec::load_stored(tasks, task_id)?;
    let mut patch = BTreeMap::new();
    super::codec::put(
        &mut patch,
        "declaredPaths",
        JsonValue::Array(normalized.into_iter().map(JsonValue::String).collect()),
    );
    super::codec::patch_stored(tasks, task_id, stored.version, patch)?;
    Ok(())
}
