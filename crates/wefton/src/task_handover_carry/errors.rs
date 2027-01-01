use super::*;

pub(super) fn not_found(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: message.to_string(),
        details: BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("handover_carry_missing".to_string()),
        )]),
    }
}

pub(super) fn refused(reason: &str, message: String, folder: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("folder".to_string(), JsonValue::String(folder.to_string())),
        ]),
    }
}

pub(super) fn too_large(old: &str, old_folder: &str, what: &str) -> WeftonError {
    refused(
        "handover_carry_too_large",
        format!(
            "hand-over cannot carry the old seat {old}'s work in {old_folder}: {what} is over the carry limit; it is left as it was — shrink it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶舊席位 {old} 在 {old_folder} 的工作：{what} 超過攜帶上限；原處未動——縮小後重跑同一移交，或加 --without-work 不攜帶工作繼續"
        ),
        old_folder,
    )
}

pub(super) fn target_unreadable(new_folder: &str) -> WeftonError {
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot read the new seat's folder {new_folder} — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取新席位的資料夾 {new_folder}——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
        ),
        new_folder,
    )
}

pub(super) fn moved_on(seat: &str, doing: &str) -> WeftonError {
    refused(
        "handover_carry_moved_on",
        format!(
            "hand-over moved on while {doing} to {seat}; run the same hand-over again / 移交在攜帶途中已被另一移交取代；請重跑同一移交"
        ),
        "",
    )
}
