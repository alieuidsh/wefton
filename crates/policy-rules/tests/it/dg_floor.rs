use std::{collections::BTreeMap, path::Path};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_policy_rules::{
    disk_guard::{DiskLevel, disk_level, disk_message},
    policy_limits::retention_limits_of,
};
const G: u64 = 1_073_741_824;
fn defaults() -> JsonValue {
    retention_limits_of(&JsonValue::Object(BTreeMap::new())).unwrap()
}
#[test]
fn dg_floor_a1_levels_and_message() {
    let limits = defaults();
    for (total, free, level) in [
        (1000 * G, 4 * G, DiskLevel::Floor),
        (1000 * G, 15 * G, DiskLevel::Warn),
        (100 * G, 15 * G, DiskLevel::Ok),
        (100 * G, 50 * G, DiskLevel::Ok),
        (100 * G, 2 * G, DiskLevel::Floor),
        (1000 * G, 5 * G, DiskLevel::Warn),
        (100 * G, 3 * G, DiskLevel::Warn),
        (100 * G, 10 * G, DiskLevel::Ok),
        (1000 * G, 20 * G, DiskLevel::Ok),
        (0, 0, DiskLevel::Ok),
    ] {
        assert_eq!(disk_level(total, free, &limits), level);
    }
    let text = disk_message(
        DiskLevel::Floor,
        2 * G,
        100 * G,
        Path::new("資料 path"),
        &limits,
    );
    for part in [
        "disk_space_low",
        "2.0 GB",
        "5.0 GB",
        "wefton maintenance",
        "policy.limits.retention.disk_floor_gb",
        "policy.limits.retention.disk_floor_percent",
        "below 5.0 GB and below 3%",
        "磁碟空間不足",
    ] {
        assert!(text.contains(part));
    }
}
#[test]
fn dg_floor_a1_validation() {
    let JsonValue::Object(map) = defaults() else {
        panic!()
    };
    for (key, n) in [
        ("disk_warn_percent", 10),
        ("disk_warn_gb", 20),
        ("disk_floor_percent", 3),
        ("disk_floor_gb", 5),
    ] {
        assert_eq!(map[key], JsonValue::Number(JsonNumber::Signed(n)));
    }
    for (key, value) in [("disk_floor_gb", 30), ("disk_floor_percent", 0)] {
        let limits = JsonValue::Object(BTreeMap::from([(
            "retention".into(),
            JsonValue::Object(BTreeMap::from([(
                key.into(),
                JsonValue::Number(JsonNumber::Signed(value)),
            )])),
        )]));
        let error = retention_limits_of(&limits).unwrap_err();
        if key == "disk_floor_gb" {
            assert!(
                error.message.contains("disk_floor_gb") && error.message.contains("disk_warn_gb")
            );
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("limits_invalid".into()))
            );
        }
    }
}

#[test]
fn dg_floor_small_disk_fully_free() {
    assert_eq!(disk_level(2 * G, 2 * G, &defaults()), DiskLevel::Ok);
}

#[test]
fn dg_floor_message_names_limits_without_nonexistent_command() {
    let message = disk_message(
        DiskLevel::Floor,
        G,
        1000 * G,
        Path::new("資料 path"),
        &defaults(),
    );
    for key in [
        "policy.limits.retention.disk_floor_gb",
        "policy.limits.retention.disk_floor_percent",
    ] {
        assert_eq!(message.matches(key).count(), 2);
    }
    assert!(message.contains("change the project limits"));
    assert!(message.contains("調整專案限制"));
    assert!(message.contains("wefton maintenance"));
    assert!(!message.contains("policy limits set"));
    assert!(!message.contains("wefton policy"));
}
