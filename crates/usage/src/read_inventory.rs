#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadCapability {
    Native,
    Partial,
    Absent,
    Unverified,
}

pub fn map_capability(
    level: wefton_contracts::proto_vocab::CapabilityLevel,
) -> crate::read_inventory::ReadCapability {
    use wefton_contracts::proto_vocab::CapabilityLevel;
    match level {
        CapabilityLevel::Native => ReadCapability::Native,
        CapabilityLevel::Emulated => ReadCapability::Partial,
        CapabilityLevel::Unsupported => ReadCapability::Absent,
        CapabilityLevel::Unknown => ReadCapability::Unverified,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryEntry {
    pub runtime: String,
    pub family: Option<wefton_usage_rules::read_parse::SourceFamilyKind>,
    pub capability: Option<crate::read_inventory::ReadCapability>,
    pub reason: Option<wefton_usage_rules::read_parse::ReadFailureReason>,
}

pub fn inventory(
    capabilities: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
) -> Result<Vec<crate::read_inventory::InventoryEntry>, wefton_foundation::core_error::WeftonError>
{
    inventory_with_families(
        wefton_usage_rules::read_parse::source_families(),
        capabilities,
    )
}

fn inventory_with_families(
    families: Result<
        Vec<wefton_usage_rules::read_parse::SourceFamily>,
        wefton_foundation::core_error::WeftonError,
    >,
    capabilities: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
) -> Result<Vec<InventoryEntry>, wefton_foundation::core_error::WeftonError> {
    use std::collections::HashSet;
    use wefton_usage_rules::read_parse::select_family;

    let families = families?;
    let mut rows = Vec::with_capacity(families.len());
    let mut seen = HashSet::new();
    for family in &families {
        if seen.insert(family.runtime.as_str()) {
            rows.push(InventoryEntry {
                runtime: family.runtime.clone(),
                family: Some(family.kind.clone()),
                capability: Some(ReadCapability::Unverified),
                reason: not_readable_reason(Some(family), Some(ReadCapability::Unverified)),
            });
        }
    }
    for record in capabilities {
        let runtime = record.runtime_id.as_str();
        if seen.insert(runtime) && select_family(&families, runtime).is_none() {
            rows.push(InventoryEntry {
                runtime: runtime.to_owned(),
                family: None,
                capability: None,
                reason: not_readable_reason(None, None),
            });
        }
    }
    Ok(rows)
}

pub fn not_readable_reason(
    family: Option<&wefton_usage_rules::read_parse::SourceFamily>,
    capability: Option<crate::read_inventory::ReadCapability>,
) -> Option<wefton_usage_rules::read_parse::ReadFailureReason> {
    use wefton_usage_rules::read_parse::ReadFailureReason;
    if family.is_none() {
        return Some(ReadFailureReason::Unsupported);
    }
    match capability {
        None | Some(ReadCapability::Absent) => Some(ReadFailureReason::Unsupported),
        Some(ReadCapability::Unverified) => Some(ReadFailureReason::Unverified),
        Some(ReadCapability::Native) | Some(ReadCapability::Partial) => None,
    }
}

const PLUGIN_STATUS_KEY: &str = "plugin";
const REMOVED_PLUGIN_STATUS: &str = "REMOVED";

fn binding_removed(binding: &wefton_contracts::usage_records::UsageBinding) -> bool {
    binding
        .statuses
        .get(PLUGIN_STATUS_KEY)
        .is_some_and(|s| s == REMOVED_PLUGIN_STATUS)
}

pub fn display_bindings(
    bindings: &[wefton_contracts::usage_records::UsageBinding],
) -> Vec<wefton_contracts::usage_records::UsageBinding> {
    bindings
        .iter()
        .filter(|b| b.configured && !binding_removed(b))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GapClass {
    VersionUnpinned,
    CounterUnknown,
    ReaderResearch,
    AccountingSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryGap {
    pub gap: String,
    pub class: Vec<crate::read_inventory::GapClass>,
    pub owner: String,
    pub evidence: String,
    pub acceptance: String,
}

pub fn inventory_gaps() -> Vec<crate::read_inventory::InventoryGap> {
    vec![
        InventoryGap {
            gap: "meta.muse token accounting disabled (`contract_unverified`)".into(),
            class: vec![GapClass::VersionUnpinned, GapClass::CounterUnknown],
            owner: "usage-limits accounting maintainer (U12 owner)".into(),
            evidence: "A version-pinned token contract for the muse CLI with observed counters".into(),
            acceptance: "A labelled synthetic contract fixture plus one version-pinned live-format probe; until then `usage report` shows missing counters as unknown".into(),
        },
        InventoryGap {
            gap: "pi.pi quota reading absent".into(),
            class: vec![GapClass::ReaderResearch],
            owner: "usage-limits reader research (consumes agents' F5 probe)".into(),
            evidence: "The documented RPC commands give session cost and context use, no subscription window or reset".into(),
            acceptance: "A documented command with window and reset fields; until then the status says the program does not tell its usage and no turn is held for it".into(),
        },
        InventoryGap {
            gap: "api.pi quota reading absent".into(),
            class: vec![GapClass::ReaderResearch],
            owner: "usage-limits reader research with the human-configured provider owner".into(),
            evidence: "A provider quota endpoint/response for the configured route".into(),
            acceptance: "Provider-documented quota response mapped to a source family; until then unknown, not zero".into(),
        },
        InventoryGap {
            gap: "github.copilot token gap".into(),
            class: vec![GapClass::AccountingSource],
            owner: "usage-limits accounting maintainer (tokens)".into(),
            evidence: "Exporter wire format for telemetry spans".into(),
            acceptance: "A captured versioned telemetry fixture".into(),
        },
        InventoryGap {
            gap: "xai.grok token gap".into(),
            class: vec![GapClass::AccountingSource],
            owner: "usage-limits accounting maintainer (tokens)".into(),
            evidence: "`grok usage --json` is read between turns; a fixed-build token source is still pending".into(),
            acceptance: "A vendor token fixture pinned to a build".into(),
        },
        InventoryGap {
            gap: "cursor.cursor quota + token gaps".into(),
            class: vec![GapClass::ReaderResearch, GapClass::AccountingSource],
            owner: "usage-limits reader research (quota); usage-limits accounting maintainer (tokens)".into(),
            evidence: "Installed-CLI `--help`/ACP confirmation (research pages 403) and a verified token contract".into(),
            acceptance: "Installed-CLI probe record; until then both rows unknown/not readable".into(),
        },
    ]
}

#[cfg(test)]
mod inventory_tests {
    use super::{inventory, inventory_with_families};
    use std::collections::BTreeMap;
    use wefton_contracts::usage_records::RuntimeCapabilityRecord;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    #[test]
    fn inventory_registry_error_is_unchanged() {
        let error = WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "registry failure".into(),
            details: BTreeMap::from([("source".into(), JsonValue::String("registry".into()))]),
        };
        let record = RuntimeCapabilityRecord {
            runtime_id: "example.unknown".into(),
            runtime_version: "fixed".into(),
            modes: Vec::new(),
            probed_at: std::time::UNIX_EPOCH,
            evidence_refs: Vec::new(),
        };
        let result = inventory_with_families(Err(error.clone()), &[record]);
        assert!(
            result == Err(error),
            "registry error is returned unchanged without partial rows"
        );
    }

    #[test]
    fn inventory_registry_seam_matches_public() {
        let families = wefton_usage_rules::read_parse::source_families().expect("registry");
        assert!(
            inventory_with_families(Ok(families), &[]) == inventory(&[]),
            "public inventory uses the same registry path"
        );
    }
}
