use std::path::Path;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

#[derive(Debug, Clone, PartialEq)]
pub enum DiskLevel {
    Ok,
    Warn,
    Floor,
}

fn limit(host_limits: &JsonValue, key: &str, fallback: f64) -> f64 {
    let JsonValue::Object(map) = host_limits else {
        return fallback;
    };
    match map.get(key) {
        Some(JsonValue::Number(JsonNumber::Signed(n))) => *n as f64,
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n as f64,
        Some(JsonValue::Number(JsonNumber::Float(n))) => *n,
        _ => fallback,
    }
}

pub fn disk_level(total_bytes: u64, free_bytes: u64, host_limits: &JsonValue) -> DiskLevel {
    if total_bytes == 0 {
        return DiskLevel::Ok;
    }
    let gb = free_bytes as f64 / 1_073_741_824.0;
    let percent = free_bytes as f64 * 100.0 / total_bytes as f64;
    if gb < limit(host_limits, "disk_floor_gb", 5.0)
        && percent < limit(host_limits, "disk_floor_percent", 3.0)
    {
        DiskLevel::Floor
    } else if gb < limit(host_limits, "disk_warn_gb", 20.0)
        && percent < limit(host_limits, "disk_warn_percent", 10.0)
    {
        DiskLevel::Warn
    } else {
        DiskLevel::Ok
    }
}

pub fn disk_message(
    level: DiskLevel,
    free_bytes: u64,
    total_bytes: u64,
    volume: &Path,
    host_limits: &JsonValue,
) -> String {
    let (code, en, zh, gb_key, pct_key, gb_default, pct_default) = match level {
        DiskLevel::Floor => (
            "disk_space_low",
            "wefton starts no new runs",
            "wefton 不會啟動新的執行",
            "disk_floor_gb",
            "disk_floor_percent",
            5.0,
            3.0,
        ),
        _ => (
            "disk_space_warning",
            "disk space is low",
            "磁碟空間偏低",
            "disk_warn_gb",
            "disk_warn_percent",
            20.0,
            10.0,
        ),
    };
    let gb = free_bytes as f64 / 1_073_741_824.0;
    let pct = if total_bytes == 0 {
        0.0
    } else {
        free_bytes as f64 * 100.0 / total_bytes as f64
    };
    let threshold = limit(host_limits, gb_key, gb_default);
    let percent = limit(host_limits, pct_key, pct_default);
    let path = volume.display();
    format!(
        "{code}: only {gb:.1} GB ({pct:.0}%) free on {path}; {en} below {threshold:.1} GB and below {percent}% free. Free space with `wefton maintenance`, remove old worktrees, or change the project limits policy.limits.retention.{gb_key} or policy.limits.retention.{pct_key}. / 磁碟空間不足：{path} 只剩 {gb:.1} GB（{pct:.0}%）；可用空間低於 {threshold:.1} GB 且低於 {percent}% 時{zh}。請執行 `wefton maintenance`、移除舊的工作樹，或調整專案限制 policy.limits.retention.{gb_key} 或 policy.limits.retention.{pct_key}。"
    )
}
