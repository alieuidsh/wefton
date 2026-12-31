use super::document::{CliBlock, ListDocument};
use super::resolve::{compare_for, same_version_for};

impl CliBlock {
    pub fn row_version(&self, version: &str) -> Option<&super::document::VersionRow> {
        self.versions
            .iter()
            .find(|row| same_version_for(&self.runtime_id, &row.version, version))
    }
}

pub fn merge(floor: &ListDocument, document: Option<&ListDocument>) -> ListDocument {
    merge_reported(floor, document).0
}

/// Merge a signed list over the floor. A list can only raise: a block
/// the list does not name keeps its floor rows, the merged minimum is
/// the higher of the two, and a signed row below the floor minimum is
/// not taken. The second value names the skipped rows as
/// `runtime_id version` pairs, for the log.
pub fn merge_reported(
    floor: &ListDocument,
    document: Option<&ListDocument>,
) -> (ListDocument, Vec<String>) {
    let Some(document) = document else {
        return (with_policy_blocks(floor.clone()), Vec::new());
    };
    let mut skipped = Vec::new();
    let mut merged = floor.clone();
    merged.sequence = document.sequence;
    merged.expires_at = document.expires_at.clone();
    merged.deny = document.deny.clone();
    for block in &document.clis {
        match merged
            .clis
            .iter_mut()
            .find(|base| base.runtime_id == block.runtime_id)
        {
            Some(base) => {
                let floor_minimum = base.min_version.clone();
                if compare_for(&block.runtime_id, &block.min_version, &base.min_version)
                    == std::cmp::Ordering::Greater
                {
                    base.min_version = block.min_version.clone();
                }
                for row in &block.versions {
                    let in_floor = base.versions.iter().any(|floor_row| {
                        same_version_for(&block.runtime_id, &floor_row.version, &row.version)
                    });
                    if !in_floor
                        && compare_for(&block.runtime_id, &row.version, &floor_minimum).is_lt()
                    {
                        skipped.push(format!("{} {}", block.runtime_id, row.version));
                        continue;
                    }
                    match base.versions.iter_mut().find(|existing| {
                        same_version_for(&block.runtime_id, &existing.version, &row.version)
                    }) {
                        Some(existing) => {
                            let mut signed = row.clone();
                            signed.platforms.extend(
                                existing
                                    .platforms
                                    .iter()
                                    .filter(|platform| {
                                        !row.platforms
                                            .iter()
                                            .any(|p| p.os == platform.os && p.arch == platform.arch)
                                    })
                                    .cloned(),
                            );
                            *existing = signed;
                        }
                        None => base.versions.push(row.clone()),
                    }
                }
            }
            None => merged.clis.push(block.clone()),
        }
    }
    for policy in &document.policies {
        if merged.policy(&policy.runtime_id).is_none() {
            merged.policies.push(policy.clone());
        }
    }
    merged.issued_at = document.issued_at.clone();
    merged.client = document.client.clone();
    merged.skipped = document.skipped.clone();
    let mut merged = with_policy_blocks(merged);
    for (runtime_id, minimum) in document.dropped_minimums() {
        if let Some(block) = merged
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == runtime_id)
            && compare_for(runtime_id, minimum, &block.min_version).is_gt()
        {
            block.min_version = minimum.to_owned();
        }
    }
    (merged, skipped)
}

/// Every runtime whose policy the client verifies end to end gets a block, so
/// admission and launch see it even when no signed row names it yet. The
/// block carries no rows: each release is verified against the vendor's
/// signed package. Checksum-only policies add no block; they apply to rows a
/// signed list provides. A signed block keeps its own minimum.
fn with_policy_blocks(mut merged: ListDocument) -> ListDocument {
    for policy in &merged.policies {
        if !policy.client_verifiable()
            || merged
                .clis
                .iter()
                .any(|block| block.runtime_id == policy.runtime_id)
        {
            continue;
        }
        merged.clis.push(CliBlock {
            runtime_id: policy.runtime_id.clone(),
            protocol_id: policy.protocol_id.clone(),
            min_version: policy.min_version.clone(),
            vendor_evidence_kind: policy.evidence,
            npm_package: policy.npm_package.clone(),
            versions: Vec::new(),
        });
    }
    merged
}

/// A block that exists only because a trust policy names the runtime.
pub fn is_policy_only(list: &ListDocument, block: &CliBlock) -> bool {
    block.versions.is_empty() && list.policy(&block.runtime_id).is_some()
}

/// Drop the blocks [`merge`] added for trust policies, leaving the signed
/// rows only.
pub fn strip_policy_blocks(list: &mut ListDocument) {
    let policy_only: Vec<String> = list
        .clis
        .iter()
        .filter(|block| is_policy_only(list, block))
        .map(|block| block.runtime_id.clone())
        .collect();
    list.clis
        .retain(|block| !policy_only.contains(&block.runtime_id));
}

#[cfg(test)]
#[path = "merge_floor_tests.rs"]
mod floor_deny_tests;
