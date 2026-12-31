use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use wefton_contracts::proto_vocab::CapabilityLevel;
use wefton_contracts::usage_records::{PoolModelAssociation, UsageBinding};
use wefton_usage::read_inventory::{
    GapClass, ReadCapability, display_bindings, inventory_gaps, map_capability, not_readable_reason,
};
use wefton_usage_rules::read_parse::{ReadFailureReason, SourceFamily, SourceFamilyKind};

fn codex_family() -> SourceFamily {
    SourceFamily {
        runtime: "openai.codex".into(),
        kind: SourceFamilyKind::RpcJson,
        label: "codex".into(),
        agent: "codex".into(),
        command: "app-server".into(),
        args: vec!["account/rateLimits/read".into()],
        stdin: Vec::new(),
        until: None,
        percent_meaning: None,
        field_path: Vec::new(),
        used_percent_field: None,
        reset_field: None,
        reason_field: None,
        windows: BTreeMap::new(),
        pool: None,
        field: None,
        experimental: false,
        version: None,
        evidence: Vec::new(),
    }
}

const PLUGIN_STATUS_KEY: &str = "plugin";
const REMOVED_PLUGIN_STATUS: &str = "REMOVED";

fn sample_binding(
    project_id: &str,
    runtime: &str,
    binding_id: &str,
    configured: bool,
    agent_id: Option<&str>,
    plugin_status: Option<&str>,
) -> UsageBinding {
    let mut statuses = BTreeMap::new();
    if let Some(state) = plugin_status {
        statuses.insert(PLUGIN_STATUS_KEY.into(), state.into());
    }
    UsageBinding {
        project_id: project_id.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: binding_id.into(),
        pool_model_associations: vec![PoolModelAssociation {
            pool: "default".into(),
            model_scope: None,
        }],
        selected_at: SystemTime::UNIX_EPOCH,
        assigned_at: None,
        statuses,
        agent_id: agent_id.map(str::to_string),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured,
    }
}

#[test]
fn s161_map_capability_native_is_native() {
    assert_eq!(
        map_capability(CapabilityLevel::Native),
        ReadCapability::Native
    );
}

#[test]
fn s161_map_capability_emulated_is_partial() {
    assert_eq!(
        map_capability(CapabilityLevel::Emulated),
        ReadCapability::Partial
    );
}

#[test]
fn s161_map_capability_unsupported_is_absent() {
    assert_eq!(
        map_capability(CapabilityLevel::Unsupported),
        ReadCapability::Absent
    );
}

#[test]
fn s161_map_capability_unknown_is_unverified() {
    assert_eq!(
        map_capability(CapabilityLevel::Unknown),
        ReadCapability::Unverified
    );
}

#[test]
fn s161_not_readable_without_family_is_unsupported() {
    assert_eq!(
        not_readable_reason(None, Some(ReadCapability::Native)),
        Some(ReadFailureReason::Unsupported)
    );
}

#[test]
fn s161_not_readable_absent_capability_is_unsupported() {
    let family = codex_family();
    assert_eq!(
        not_readable_reason(Some(&family), Some(ReadCapability::Absent)),
        Some(ReadFailureReason::Unsupported)
    );
}

#[test]
fn s161_not_readable_unverified_is_unverified() {
    let family = codex_family();
    assert_eq!(
        not_readable_reason(Some(&family), Some(ReadCapability::Unverified)),
        Some(ReadFailureReason::Unverified)
    );
}

#[test]
fn edge_not_readable_family_present() {
    let family = codex_family();
    assert_eq!(
        not_readable_reason(Some(&family), Some(ReadCapability::Absent)),
        Some(ReadFailureReason::Unsupported)
    );
}

#[test]
fn edge_not_readable_native_no_reason() {
    let family = codex_family();
    assert_eq!(
        not_readable_reason(Some(&family), Some(ReadCapability::Native)),
        None
    );
}

#[test]
fn edge_display_bindings_empty_list() {
    assert!(display_bindings(&[]).is_empty());
}

#[test]
fn s161_display_keeps_configured_binding_without_agent() {
    let binding = sample_binding("proj-a", "openai.codex", "bind-a", true, None, None);
    let shown = display_bindings(std::slice::from_ref(&binding));
    assert_eq!(shown, vec![binding]);
}

#[test]
fn s161_display_suppresses_unconfigured_binding() {
    let control_with_configured_flipped =
        sample_binding("proj-a", "openai.codex", "bind-a", false, None, None);
    assert!(display_bindings(std::slice::from_ref(&control_with_configured_flipped)).is_empty());
    let hidden = sample_binding("proj-a", "meta.muse", "bind-inv", false, None, None);
    let kept = sample_binding(
        "proj-a",
        "openai.codex",
        "bind-a",
        true,
        Some("agent-1"),
        None,
    );
    let shown = display_bindings(&[hidden, kept.clone()]);
    assert_eq!(shown, vec![kept]);
}

#[test]
fn s161_display_suppresses_removed_binding() {
    let removed = sample_binding(
        "proj-a",
        "openai.codex",
        "bind-a",
        true,
        None,
        Some(REMOVED_PLUGIN_STATUS),
    );
    assert!(display_bindings(std::slice::from_ref(&removed)).is_empty());
    let kept = sample_binding("proj-a", "openai.codex", "bind-kept", true, None, None);
    let shown = display_bindings(&[removed, kept.clone()]);
    assert_eq!(shown, vec![kept]);
}

#[test]
fn a2_inventory_gaps_rows() {
    let gaps = inventory_gaps();
    assert_eq!(gaps.len(), 6);
    let actual: BTreeSet<&str> = gaps.iter().map(|gap| gap.gap.as_str()).collect();
    let expected = BTreeSet::from([
        "meta.muse token accounting disabled (`contract_unverified`)",
        "pi.pi quota reading absent",
        "api.pi quota reading absent",
        "github.copilot token gap",
        "xai.grok token gap",
        "cursor.cursor quota + token gaps",
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn a2_gap_muse_tokens_class_owner() {
    let gap = inventory_gaps()
        .into_iter()
        .find(|g| g.gap.contains("meta.muse"))
        .expect("muse gap");
    assert_eq!(
        gap.class,
        vec![GapClass::VersionUnpinned, GapClass::CounterUnknown]
    );
    assert_eq!(gap.owner, "usage-limits accounting maintainer (U12 owner)");
    assert!(gap.acceptance.starts_with(
        "A labelled synthetic contract fixture plus one version-pinned live-format probe"
    ));
}

#[test]
fn a2_gap_pi_quota_class_owner() {
    let gap = inventory_gaps()
        .into_iter()
        .find(|g| g.gap.starts_with("pi.pi"))
        .expect("pi.pi gap");
    assert_eq!(gap.class, vec![GapClass::ReaderResearch]);
    assert_eq!(
        gap.owner,
        "usage-limits reader research (consumes agents' F5 probe)"
    );
}

#[test]
fn a2_gap_api_pi_quota_class_owner() {
    let gap = inventory_gaps()
        .into_iter()
        .find(|g| g.gap.starts_with("api.pi"))
        .expect("api.pi gap");
    assert_eq!(gap.class, vec![GapClass::ReaderResearch]);
    assert_eq!(
        gap.owner,
        "usage-limits reader research with the human-configured provider owner"
    );
}

#[test]
fn a2_gap_copilot_grok_cursor_classes() {
    let gaps = inventory_gaps();
    // Copilot's quota is read now: only its token gap stands, like Grok's.
    for needle in ["github.copilot", "xai.grok"] {
        let gap = gaps
            .iter()
            .find(|g| g.gap.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle}"));
        assert_eq!(gap.class, vec![GapClass::AccountingSource]);
        assert_eq!(gap.owner, "usage-limits accounting maintainer (tokens)");
    }
    let gap = gaps
        .iter()
        .find(|g| g.gap.contains("cursor.cursor"))
        .expect("missing cursor.cursor");
    assert_eq!(
        gap.class,
        vec![GapClass::ReaderResearch, GapClass::AccountingSource]
    );
    assert_eq!(
        gap.owner,
        "usage-limits reader research (quota); usage-limits accounting maintainer (tokens)"
    );
}

fn inventory_record(runtime: &str) -> wefton_contracts::usage_records::RuntimeCapabilityRecord {
    wefton_contracts::usage_records::RuntimeCapabilityRecord {
        runtime_id: runtime.into(),
        runtime_version: "fixed".into(),
        modes: Vec::new(),
        probed_at: std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(42))
            .expect("fixed test time"),
        evidence_refs: Vec::new(),
    }
}

fn registry_entries() -> Vec<wefton_usage::read_inventory::InventoryEntry> {
    wefton_usage_rules::read_parse::source_families()
        .expect("registry")
        .into_iter()
        .map(|f| wefton_usage::read_inventory::InventoryEntry {
            runtime: f.runtime,
            family: Some(f.kind),
            capability: Some(ReadCapability::Unverified),
            reason: Some(ReadFailureReason::Unverified),
        })
        .collect()
}

fn unknown_entry(runtime: &str) -> wefton_usage::read_inventory::InventoryEntry {
    wefton_usage::read_inventory::InventoryEntry {
        runtime: runtime.into(),
        family: None,
        capability: None,
        reason: Some(ReadFailureReason::Unsupported),
    }
}

#[test]
fn inventory_empty_registry_order() {
    let expected = registry_entries();
    assert!(
        expected[0].runtime == "openai.codex",
        "first registry runtime"
    );
    assert!(
        wefton_usage::read_inventory::inventory(&[]).expect("inventory") == expected,
        "registry entries"
    );
}

#[test]
fn inventory_one_unknown() {
    let mut expected = registry_entries();
    expected.push(unknown_entry("example.unknown"));
    assert!(
        wefton_usage::read_inventory::inventory(&[inventory_record("example.unknown")])
            .expect("inventory")
            == expected,
        "unknown follows registry"
    );
}

#[test]
fn inventory_unknown_order() {
    let mut expected = registry_entries();
    expected.extend([unknown_entry("example.B"), unknown_entry("example.A")]);
    assert!(
        wefton_usage::read_inventory::inventory(&[
            inventory_record("example.B"),
            inventory_record("example.A")
        ])
        .expect("inventory")
            == expected,
        "input order"
    );
}

#[test]
fn inventory_duplicate_unknown() {
    let mut expected = registry_entries();
    expected.push(unknown_entry("example.unknown"));
    assert!(
        wefton_usage::read_inventory::inventory(&[
            inventory_record("example.unknown"),
            inventory_record("example.unknown")
        ])
        .expect("inventory")
            == expected,
        "duplicate omitted"
    );
}

#[test]
fn inventory_known_with_modes() {
    let expected = registry_entries();
    let mut record = inventory_record(&expected[0].runtime);
    record
        .modes
        .push(wefton_contracts::usage_records::ModeCapability {
            mode: "any".into(),
            capabilities: BTreeMap::from([("any".into(), CapabilityLevel::Native)]),
        });
    assert!(
        wefton_usage::read_inventory::inventory(&[record]).expect("inventory") == expected,
        "known row remains unverified"
    );
}

#[test]
fn inventory_near_miss_ids() {
    let mut expected = registry_entries();
    let runtime = expected[0].runtime.clone();
    let spaced = format!("{runtime} ");
    let upper = runtime.to_ascii_uppercase();
    expected.extend([unknown_entry(&spaced), unknown_entry(&upper)]);
    assert!(
        wefton_usage::read_inventory::inventory(&[
            inventory_record(&spaced),
            inventory_record(&upper)
        ])
        .expect("inventory")
            == expected,
        "exact matching"
    );
}

#[test]
fn inventory_empty_id() {
    let mut expected = registry_entries();
    expected.push(unknown_entry(""));
    assert!(
        wefton_usage::read_inventory::inventory(&[inventory_record("")]).expect("inventory")
            == expected,
        "empty id retained"
    );
}

#[test]
fn inventory_many_duplicates() {
    let mut expected = registry_entries();
    expected.push(unknown_entry("example.unknown"));
    let records = vec![inventory_record("example.unknown"); 10_000];
    assert!(
        wefton_usage::read_inventory::inventory(&records).expect("inventory") == expected,
        "many duplicates omitted"
    );
}

#[test]
fn inventory_many_distinct() {
    let mut expected = registry_entries();
    let records: Vec<_> = (0..1_000)
        .map(|i| inventory_record(&format!("example.{i}")))
        .collect();
    expected.extend((0..1_000).map(|i| unknown_entry(&format!("example.{i}"))));
    let rows = wefton_usage::read_inventory::inventory(&records).expect("inventory");
    assert!(rows == expected, "all distinct rows in order");
    let offset = registry_entries().len();
    assert!(
        rows.len() == offset + 1_000
            && rows[offset] == unknown_entry("example.0")
            && rows[offset + 500] == unknown_entry("example.500")
            && rows[offset + 999] == unknown_entry("example.999"),
        "count and positions"
    );
}
