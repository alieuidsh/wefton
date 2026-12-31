//! Protection skip counts shared by `index` and `status`: how many files
//! the red list, secret file names, and outside links refused, by reason,
//! plus the bounded name list the `--show-skipped` flag reveals.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// Skip reason key for files the sandbox red list refuses.
pub const RED_LISTED: &str = "red_listed";
/// Skip reason key for secret-shaped file names.
pub const SECRET_NAME: &str = "secret_name";
/// Skip reason key for links out of the library root.
pub const SYMLINK: &str = "symlink";

/// How many refused names one library record remembers for `--show-skipped`.
pub const MAX_STORED_SKIPPED: usize = 256;

/// Files refused before they were opened, by reason. The counts never
/// carry names; the names travel separately behind `--show-skipped`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkipCounts {
    pub red_listed: u64,
    pub secret_name: u64,
    pub symlink: u64,
    /// Every other reason a file was left out (broken, unreadable, capped).
    pub other: u64,
}

/// Whether a skip reason hides the file for protection, so its name
/// waits for `--show-skipped`. Every other reason is shown at once.
pub fn is_protection(reason: &str) -> bool {
    matches!(reason, RED_LISTED | SECRET_NAME | SYMLINK)
}

impl SkipCounts {
    /// Count one left-out file under its reason. Every reason counts.
    pub fn record(&mut self, reason: &str) {
        match reason {
            RED_LISTED => self.red_listed += 1,
            SECRET_NAME => self.secret_name += 1,
            SYMLINK => self.symlink += 1,
            _ => self.other += 1,
        }
    }

    /// How many files were left out for any reason.
    pub fn total(&self) -> u64 {
        self.red_listed + self.secret_name + self.symlink + self.other
    }

    /// The count line: per-reason counts plus the total, never any names.
    pub fn json(&self) -> Value {
        json!({
            RED_LISTED: self.red_listed,
            SECRET_NAME: self.secret_name,
            SYMLINK: self.symlink,
            "other": self.other,
            "total_skipped": self.total(),
        })
    }

    fn number(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    fn as_u64(value: Option<&JsonValue>) -> u64 {
        match value {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
            _ => 0,
        }
    }

    /// Store the counts on the library record for `status` to report.
    pub fn to_record(&self) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (RED_LISTED.into(), Self::number(self.red_listed)),
            (SECRET_NAME.into(), Self::number(self.secret_name)),
            (SYMLINK.into(), Self::number(self.symlink)),
            ("other".into(), Self::number(self.other)),
        ]))
    }

    /// Read back what [`Self::to_record`] stored. Missing or unreadable
    /// counts read as zero: counts are observability, never an access
    /// decision, so an old record without them stays readable.
    pub fn from_record(value: Option<&JsonValue>) -> Self {
        match value {
            Some(JsonValue::Object(map)) => Self {
                red_listed: Self::as_u64(map.get(RED_LISTED)),
                secret_name: Self::as_u64(map.get(SECRET_NAME)),
                symlink: Self::as_u64(map.get(SYMLINK)),
                other: Self::as_u64(map.get("other")),
            },
            _ => Self::default(),
        }
    }
}

/// The refused `(path, reason)` pairs for one library record, oldest
/// first, capped at [`MAX_STORED_SKIPPED`].
pub fn entries_to_record(entries: &[(String, String)]) -> JsonValue {
    JsonValue::Array(
        entries
            .iter()
            .take(MAX_STORED_SKIPPED)
            .map(|(path, reason)| {
                JsonValue::Object(BTreeMap::from([
                    ("path".into(), JsonValue::String(path.clone())),
                    ("reason".into(), JsonValue::String(reason.clone())),
                ]))
            })
            .collect(),
    )
}

/// Read back what [`entries_to_record`] stored, skipping malformed rows.
pub fn entries_from_record(value: Option<&JsonValue>) -> Vec<Value> {
    let Some(JsonValue::Array(rows)) = value else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| match row {
            JsonValue::Object(map) => match (map.get("path"), map.get("reason")) {
                (Some(JsonValue::String(path)), Some(JsonValue::String(reason))) => {
                    Some(json!({"path": path, "reason": reason}))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}
