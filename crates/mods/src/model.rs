//! The v1 mod shape: manifest settings plus the role texts.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// The only mod format this build reads.
pub const FORMAT_VERSION: u32 = 1;
/// Biggest single mod file (every `.md` and `mod.toml`).
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Biggest sum of all mod files.
pub const MAX_TOTAL_BYTES: u64 = 512 * 1024;
/// Roles the core knows: every mod carries L1 style for each of them.
pub const ROLES: [&str; 4] = ["worker", "reviewer", "researcher", "dispatcher"];
/// L2 detail pages: the shared page plus one per role.
pub const DETAIL_PAGES: [&str; 5] = ["shared", "worker", "reviewer", "researcher", "dispatcher"];

/// Relative path of the manifest inside a mod folder.
pub const MANIFEST_FILE: &str = "mod.toml";

/// Every file a v1 mod carries, relative to the mod folder root.
pub fn mod_files() -> Vec<String> {
    let mut files = vec![MANIFEST_FILE.to_owned()];
    for role in ROLES {
        files.push(format!("roles/{role}.md"));
    }
    for page in DETAIL_PAGES {
        files.push(format!("details/{page}.md"));
    }
    files
}

/// `[review]` settings of a mod manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSettings {
    pub mode: String,
    pub max_rework_rounds: u32,
    pub second_look_percent: u8,
    pub blocks_after_first: String,
    pub confirm_repair: bool,
    pub repair_files: u32,
    pub repair_lines: u32,
}

/// `[checks]` settings of a mod manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSettings {
    pub rerun_failed_once: bool,
}

/// The validated `mod.toml` of one mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModManifest {
    pub format_version: u32,
    pub id: String,
    pub version: String,
    pub min_wefton: String,
    pub review: ReviewSettings,
    pub checks: CheckSettings,
}

/// The validated texts of one mod: L1 style per role and L2 detail pages.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModTexts {
    pub roles: BTreeMap<String, String>,
    pub details: BTreeMap<String, String>,
}

/// What a task and a project record keep about the mod that applies:
/// identity plus the settings snapshot taken when the mod was chosen.
/// Texts always come from the store, addressed by `digest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSelection {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub mode: String,
    pub max_rework_rounds: u32,
    pub second_look_percent: u8,
    pub blocks_after_first: String,
    pub rerun_failed_once: bool,
}

impl ModSelection {
    pub fn to_json(&self) -> JsonValue {
        let mut review = BTreeMap::from([
            ("mode".into(), JsonValue::String(self.mode.clone())),
            (
                "maxReworkRounds".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(self.max_rework_rounds))),
            ),
            (
                "blocksAfterFirst".into(),
                JsonValue::String(self.blocks_after_first.clone()),
            ),
        ]);
        if self.second_look_percent != 0 {
            review.insert(
                "secondLookPercent".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(self.second_look_percent))),
            );
        }
        JsonValue::Object(BTreeMap::from([
            ("id".into(), JsonValue::String(self.id.clone())),
            ("version".into(), JsonValue::String(self.version.clone())),
            ("digest".into(), JsonValue::String(self.digest.clone())),
            ("review".into(), JsonValue::Object(review)),
            (
                "checks".into(),
                JsonValue::Object(BTreeMap::from([(
                    "rerunFailedOnce".into(),
                    JsonValue::Bool(self.rerun_failed_once),
                )])),
            ),
        ]))
    }

    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let root = as_object(value)?;
        let review = root.get("review").and_then(as_object)?;
        Some(ModSelection {
            id: string_field(root, "id")?,
            version: string_field(root, "version")?,
            digest: string_field(root, "digest")?,
            mode: string_field(review, "mode")?,
            second_look_percent: uint_field(review, "secondLookPercent")
                .filter(|p| *p <= 100)
                .and_then(|p| u8::try_from(p).ok())
                .unwrap_or_default(),
            max_rework_rounds: u32::try_from(uint_field(review, "maxReworkRounds")?).ok()?,
            blocks_after_first: string_field(review, "blocksAfterFirst")
                .unwrap_or_else(|| "all".to_owned()),
            rerun_failed_once: root
                .get("checks")
                .and_then(as_object)
                .and_then(|checks| match checks.get("rerunFailedOnce") {
                    Some(JsonValue::Bool(flag)) => Some(*flag),
                    _ => None,
                })
                .unwrap_or(false),
        })
    }
}

fn as_object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn string_field(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn uint_field(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match map.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_json_roundtrip() {
        let selection = ModSelection {
            id: "mine".into(),
            version: "1.2.0".into(),
            digest: "d".repeat(64),
            mode: "t3-only".into(),
            max_rework_rounds: 5,
            second_look_percent: 40,
            blocks_after_first: "all".into(),
            rerun_failed_once: false,
        };
        let back = ModSelection::from_json(&selection.to_json()).unwrap();
        assert_eq!(back, selection);
        assert_eq!(ModSelection::from_json(&JsonValue::Null), None);
    }

    #[test]
    fn mod_files_cover_manifest_roles_details() {
        let files = mod_files();
        assert_eq!(files.len(), 10);
        assert!(files.contains(&"mod.toml".to_owned()));
        for role in ROLES {
            assert!(files.contains(&format!("roles/{role}.md")));
        }
        for page in DETAIL_PAGES {
            assert!(files.contains(&format!("details/{page}.md")));
        }
    }
}
