//! Verified restack scope shared across report, assignment, partition, and settlement.

use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;

pub const RESTACK_MAX_FILES: usize = 5000;
pub const RESTACK_MAX_PATCHES: usize = 1000;

/// One bound restack scope: endpoints, ancestry proof, changed/dropped patches,
/// changed files, and a tamper-evident digest covering every field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestackScope {
    pub old_base: String,
    pub old_tip: String,
    pub new_base: String,
    pub new_tip: String,
    pub target_ancestor_verified: bool,
    pub changed_files: Vec<String>,
    pub changed_patches: Vec<String>,
    pub dropped_patches: Vec<String>,
    pub scope_digest: String,
}

pub fn is_oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 512 && !path.contains('\0')
}

impl RestackScope {
    /// Construct a verified restack scope and compute its canonical digest.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        old_base: String,
        old_tip: String,
        new_base: String,
        new_tip: String,
        target_ancestor_verified: bool,
        mut changed_files: Vec<String>,
        changed_patches: Vec<String>,
        dropped_patches: Vec<String>,
    ) -> Self {
        changed_files.sort();
        changed_files.dedup();
        let scope_digest = Self::compute_digest(
            &old_base,
            &old_tip,
            &new_base,
            &new_tip,
            target_ancestor_verified,
            &changed_files,
            &changed_patches,
            &dropped_patches,
        );
        Self {
            old_base,
            old_tip,
            new_base,
            new_tip,
            target_ancestor_verified,
            changed_files,
            changed_patches,
            dropped_patches,
            scope_digest,
        }
    }

    /// Canonical digest binding endpoints, ancestry proof, files, and patch lists.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_digest(
        old_base: &str,
        old_tip: &str,
        new_base: &str,
        new_tip: &str,
        target_ancestor_verified: bool,
        changed_files: &[String],
        changed_patches: &[String],
        dropped_patches: &[String],
    ) -> String {
        let mut buf = format!(
            "restack-v2:{old_base}:{old_tip}:{new_base}:{new_tip}:{}\n",
            if target_ancestor_verified { "1" } else { "0" }
        );
        buf.push_str("files:");
        for file in changed_files {
            buf.push_str(&file.len().to_string());
            buf.push(':');
            buf.push_str(file);
            buf.push('\0');
        }
        buf.push_str("\nchanged:");
        for patch in changed_patches {
            buf.push_str(&patch.len().to_string());
            buf.push(':');
            buf.push_str(patch);
            buf.push('\0');
        }
        buf.push_str("\ndropped:");
        for patch in dropped_patches {
            buf.push_str(&patch.len().to_string());
            buf.push(':');
            buf.push_str(patch);
            buf.push('\0');
        }
        wefton_foundation::sha256_hex(buf.as_bytes())
    }

    /// Legacy v1 endpoint-only helper retained for unit-test compatibility.
    pub fn digest(old_base: &str, old_tip: &str, new_base: &str, new_tip: &str) -> String {
        Self::compute_digest(old_base, old_tip, new_base, new_tip, true, &[], &[], &[])
    }

    /// True when every range endpoint is a full OID, target ancestry was proven,
    /// the tip actually moved to a new commit, bounds hold, and the digest matches.
    pub fn verify(&self) -> bool {
        is_oid(&self.old_base)
            && is_oid(&self.old_tip)
            && is_oid(&self.new_base)
            && is_oid(&self.new_tip)
            && self.target_ancestor_verified
            && self.old_tip != self.new_tip
            && self.changed_files.len() <= RESTACK_MAX_FILES
            && self.changed_patches.len() <= RESTACK_MAX_PATCHES
            && self.dropped_patches.len() <= RESTACK_MAX_PATCHES
            && self.changed_files.iter().all(|p| valid_path(p))
            && self.changed_patches.iter().all(|p| is_oid(p))
            && self.dropped_patches.iter().all(|p| is_oid(p))
            && self.scope_digest
                == Self::compute_digest(
                    &self.old_base,
                    &self.old_tip,
                    &self.new_base,
                    &self.new_tip,
                    self.target_ancestor_verified,
                    &self.changed_files,
                    &self.changed_patches,
                    &self.dropped_patches,
                )
    }

    pub fn to_json(&self) -> JsonValue {
        let mut map = BTreeMap::new();
        map.insert("oldBase".into(), JsonValue::String(self.old_base.clone()));
        map.insert("oldTip".into(), JsonValue::String(self.old_tip.clone()));
        map.insert("newBase".into(), JsonValue::String(self.new_base.clone()));
        map.insert("newTip".into(), JsonValue::String(self.new_tip.clone()));
        map.insert(
            "targetAncestorVerified".into(),
            JsonValue::Bool(self.target_ancestor_verified),
        );
        map.insert(
            "changedFiles".into(),
            JsonValue::Array(
                self.changed_files
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        map.insert(
            "changedPatches".into(),
            JsonValue::Array(
                self.changed_patches
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        map.insert(
            "droppedPatches".into(),
            JsonValue::Array(
                self.dropped_patches
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        map.insert(
            "scopeDigest".into(),
            JsonValue::String(self.scope_digest.clone()),
        );
        JsonValue::Object(map)
    }

    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(map) = value else {
            return None;
        };
        let text = |key: &str| match map.get(key) {
            Some(JsonValue::String(s)) => Some(s.clone()),
            _ => None,
        };
        let list = |key: &str| -> Option<Vec<String>> {
            match map.get(key) {
                Some(JsonValue::Array(items)) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            JsonValue::String(s) => out.push(s.clone()),
                            _ => return None,
                        }
                    }
                    Some(out)
                }
                _ => None,
            }
        };
        let target_ancestor_verified = match map.get("targetAncestorVerified") {
            Some(JsonValue::Bool(v)) => *v,
            _ => return None,
        };
        Some(Self {
            old_base: text("oldBase")?,
            old_tip: text("oldTip")?,
            new_base: text("newBase")?,
            new_tip: text("newTip")?,
            target_ancestor_verified,
            changed_files: list("changedFiles")?,
            changed_patches: list("changedPatches")?,
            dropped_patches: list("droppedPatches")?,
            scope_digest: text("scopeDigest")?,
        })
    }
}
