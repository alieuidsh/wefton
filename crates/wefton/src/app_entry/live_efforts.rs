//! The effort names a runtime offers at this host: the list the last probe
//! stored, else the manifest's own names. Planning, open and turn read
//! them here.

use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StatePorts;
use wefton_transports::acp_manifest::AcpManifest;

/// The effort levels the last probe stored for a runtime's model, if any.
/// Without a model the first row speaks: the session's current model. No rows, no match, or an unreadable
/// policy means no list: the manifest rules. Rows a replaced binary
/// or a changed sign-in left behind do not speak either: only the
/// program and login in place vouch for a launch.
pub(crate) fn stored_live_efforts(
    state: &dyn StatePorts,
    id: &str,
    model: Option<&str>,
) -> Vec<String> {
    let Ok(Some(row)) = state.store().get("model-policy", "policy") else {
        return Vec::new();
    };
    let Ok(policy) =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(row.fields))
    else {
        return Vec::new();
    };
    let live = retain_current_entries(policy.catalog, state);
    let policy = wefton_model_rules::model_policy::ModelPolicy {
        catalog: live,
        ..policy
    };
    live_efforts_in_policy(&policy, id, model)
}

/// Keep only the catalog rows the program and sign-in in place
/// still vouch for, for the lists that show launchability. Unknown
/// on either side keeps the row.
pub(crate) fn retain_current_entries(
    catalog: Vec<wefton_model_rules::model_policy::CatalogEntry>,
    state: &dyn StatePorts,
) -> Vec<wefton_model_rules::model_policy::CatalogEntry> {
    catalog_view(catalog, state).current
}

pub(crate) fn catalog_view(
    catalog: Vec<wefton_model_rules::model_policy::CatalogEntry>,
    state: &dyn StatePorts,
) -> wefton_models::models_catalog::CatalogView {
    let inventory = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .unwrap_or_default();
    wefton_models::models_catalog::catalog_view(catalog, &inventory, state.store())
}

fn live_efforts_in_policy(
    policy: &wefton_model_rules::model_policy::ModelPolicy,
    id: &str,
    model: Option<&str>,
) -> Vec<String> {
    // The one stored-levels lookup: the catalog label, the program id,
    // or the normalized spelling, as the core matches it.
    let rows: Vec<wefton_contracts::launch_answer::CatalogRow> = policy
        .catalog
        .iter()
        .map(|entry| wefton_contracts::launch_answer::CatalogRow {
            model: entry.model.clone(),
            cli_id: entry.cli_id.clone(),
            efforts: entry.efforts.clone(),
            namespace: entry.cli.clone(),
        })
        .collect();
    wefton_contracts::acp_live_facts::stored_live_efforts(&rows, id, model)
}

/// The manifest with the levels in force. A runtime that applies no
/// effort offers none, whatever a stored list says.
pub(crate) fn with_stored_efforts(
    state: &dyn StatePorts,
    mut manifest: AcpManifest,
    model: Option<&str>,
) -> AcpManifest {
    if manifest.effort.apply.kind != "none" {
        let live = stored_live_efforts(state, &manifest.id, model);
        if !live.is_empty() {
            manifest.effort.levels = live;
        }
    }
    manifest
}

#[cfg(test)]
mod live_efforts_tests {
    use super::*;

    fn entry(cli: &str, efforts: &[&str]) -> wefton_model_rules::model_policy::CatalogEntry {
        wefton_model_rules::model_policy::CatalogEntry {
            cli: cli.to_owned(),
            model: "m".to_owned(),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            cli_id: None,
            alias_for: None,
            price: None,
            effort_multipliers: None,
            tier_evidence: None,
            tier_override: None,
            available: None,
            discovery_source: None,
            raw_ids: Vec::new(),
            tier_provenance: None,
            price_provenance: None,
            usage_provenance: None,
            research_state: None,
            probed_at: None,
            probed_binary_hash: None,
            probed_sign_in: None,
        }
    }

    #[test]
    fn stored_probe_speaks_for_its_runtime() {
        let mut policy = wefton_model_rules::model_policy::default_model_policy();
        // Stored rows carry the short cli; the lookup matches the
        // full id and the short name alike.
        policy.catalog = vec![
            entry("grok", &["none", "max"]),
            entry("copilot", &["turbo"]),
        ];
        assert_eq!(
            live_efforts_in_policy(&policy, "github.copilot", None),
            ["turbo".to_owned()]
        );
        assert_eq!(
            live_efforts_in_policy(&policy, "xai.grok", None),
            ["none".to_owned(), "max".to_owned()]
        );
        assert!(live_efforts_in_policy(&policy, "pi.pi", None).is_empty());
        policy.catalog.clear();
        assert!(live_efforts_in_policy(&policy, "github.copilot", None).is_empty());
    }
}
