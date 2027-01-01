use super::*;

/// `1.2 GiB`, `512 MiB`, `7 B`: the one human size format for text output.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// `2026-11-14` (UTC) for a millisecond timestamp. Standard library
/// only: days since the epoch to a civil date.
pub fn format_day(at_ms: u64) -> String {
    let days = (at_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_part = (5 * doy + 2) / 153;
    let day = doy - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `2 s ago`, `5 min ago`, `just now`.
pub fn format_age(age_ms: u64) -> String {
    if age_ms < 1000 {
        "just now".to_string()
    } else if age_ms < 60_000 {
        format!("{} s ago", age_ms / 1000)
    } else if age_ms < 3_600_000 {
        format!("{} min ago", age_ms / 60_000)
    } else {
        format!("{} h ago", age_ms / 3_600_000)
    }
}

/// No space with this id in this project.
pub fn unknown_space(space_id: &str) -> WeftonError {
    use wefton_contracts::printed_commands::PrintedCommand;
    let list = PrintedCommand::limits_spaces(None).render("wefton");
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!(
            "No space with this id in this project; list spaces with: {list} / 此專案沒有這個空間 ID；請用 {list} 列出空間"
        ),
        details: BTreeMap::from([
            ("reason".into(), text("space_unknown")),
            ("space".into(), text(space_id)),
        ]),
    }
}

/// Launch refused: this space's limit container is already bound to another
/// live space.
pub fn container_shared(space_id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "Launch refused: this space's limit container is already bound to another space / 已拒絕啟動：此空間的限額容器已綁定另一個空間"
            .into(),
        details: BTreeMap::from([
            ("reason".into(), text("space_limits_container_shared")),
            ("space".into(), text(space_id)),
        ]),
    }
}

/// Launch refused: this host cannot hard-cap a resource for this space.
pub fn limits_unenforceable(resource: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!(
            "Launch refused: this host cannot hard-cap {resource} for this space / 已拒絕啟動：此主機無法對此空間的 {resource} 設定硬性上限"
        ),
        details: BTreeMap::from([
            ("reason".into(), text("space_limits_unenforceable")),
            ("resource".into(), text(resource)),
        ]),
    }
}

/// Turn-outcome message for a limit breach: the stable token, the English
/// line, and the Traditional Chinese line. `None` for resources with no
/// breach message.
pub fn breach_turn_message(resource: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match resource {
        "memory" => Some((
            "space_memory_cap",
            "The space exceeded its memory cap and was stopped",
            "空間超出記憶體上限，已停止",
        )),
        "processes" => Some((
            "space_process_cap",
            "The space stayed at its process cap and was stopped",
            "空間持續達到處理程序上限，已停止",
        )),
        "disk" => Some((
            "space_disk_budget",
            "The space exceeded its disk budget and was stopped",
            "空間超出磁碟預算，已停止",
        )),
        "disk_entries" => Some((
            "space_disk_entries",
            "The space counted more entries than its cap and was stopped",
            "空間項目數超出上限，已停止",
        )),
        "disk_floor" => Some((
            "space_disk_floor",
            "The data disk ran below its free-space floor and this space had grown most, so it was stopped",
            "資料磁碟可用空間低於下限，此空間增長最多，因此停止",
        )),
        "kept_builds" => Some((
            "space_kept_build_cap",
            "The kept build folder exceeded its cache cap and the turn was stopped",
            "保留的建置資料夾超出快取上限，回合已停止",
        )),
        "kept_build_entries" => Some((
            "space_kept_build_entries",
            "The kept build folder counted more entries than its cap and the turn was stopped",
            "保留的建置資料夾項目數超出上限，回合已停止",
        )),
        "kept_build_depth" => Some((
            "space_kept_build_depth",
            "The build folder is deeper than wefton can bound and the turn was stopped",
            "建置資料夾深度超出 wefton 可測量的上限，回合已停止",
        )),
        "kept_build_unreadable" => Some((
            "space_kept_build_unreadable",
            "The build folder could not be read and the turn was stopped",
            "無法讀取建置資料夾，回合已停止",
        )),
        "disk_floor_unseen" => Some((
            "space_disk_floor_unseen",
            "The data disk ran below its free-space floor and the turn's folders could not be listed",
            "資料磁碟可用空間低於下限，且無法列出此回合的資料夾",
        )),
        "launch_timeout" => Some((
            "space_launch_timeout",
            "The launch did not become ready in time and was stopped",
            "啟動未在時限內就緒，已停止",
        )),
        _ => None,
    }
}
