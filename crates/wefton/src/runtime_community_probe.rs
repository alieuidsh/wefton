//! Community runtime probe helpers.

use super::{flag, op_of, sha256_hex};
use wefton_contracts::runtime_list::community::CommunityAdmissionRecord;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};

/// Separate exclusion list (independent of embedded agent names): agents
/// that already have a signed/native route and must never be community.
pub(super) const EXCLUDED_AGENT_NAMES: &[&str] = &["claude-code-acp"];

/// Verified reservation facts from the EFFECTIVE verified list (bundled
/// floor merged with the verified cache, the same source
/// `runtime_fetch::cached_list` uses) plus the embedded manifests.
/// Any floor or cache error is an error, never an empty list.
pub(super) fn verified_reservation(
    effective: &wefton_contracts::runtime_list::document::ListDocument,
) -> (Vec<String>, Vec<String>) {
    let mut ids: Vec<String> = Vec::new();
    let mut hashes: Vec<String> = Vec::new();
    for cli in &effective.clis {
        ids.push(cli.runtime_id.clone());
        for version in &cli.versions {
            for platform in &version.platforms {
                hashes.push(platform.executable.sha256.clone());
            }
        }
    }
    for m in wefton_transports::acp_manifest::embedded_manifests() {
        ids.push(m.id.clone());
        ids.extend(m.legacy_ids.iter().cloned());
    }
    (ids, hashes)
}

pub(super) fn registry_manifest(runtime_id: &str) -> JsonValue {
    let mut metadata = std::collections::BTreeMap::new();
    metadata.insert("id".to_string(), JsonValue::String(runtime_id.to_string()));
    let mut manifest = std::collections::BTreeMap::new();
    manifest.insert(
        "kind".to_string(),
        JsonValue::String("AgentRuntimePlugin".to_string()),
    );
    manifest.insert("metadata".to_string(), JsonValue::Object(metadata));
    JsonValue::Object(manifest)
}

/// Keep the plugin registry in the same operation as the
/// data-dir transaction (add marks Ready; remove drops the entry).
pub(super) fn sync_registry(
    args: &[String],
    context: &GlobalContext,
    text: &str,
    record: Option<&CommunityAdmissionRecord>,
) -> Result<(), WeftonError> {
    let sub = op_of(args);
    if sub != "add" && sub != "remove" {
        return Ok(());
    }
    let runtime_id = if sub == "add" {
        record.map(|r| r.runtime_id.clone()).unwrap_or_default()
    } else {
        flag(args, "--runtime").unwrap_or_default()
    };
    if runtime_id.is_empty() {
        return Ok(());
    }
    let _ = text;
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&context.data_dir)?;
    sync_registry_inner(args, context, record, &fs, sub, &runtime_id)
}

fn sync_registry_inner(
    args: &[String],
    context: &GlobalContext,
    record: Option<&CommunityAdmissionRecord>,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    sub: &str,
    runtime_id: &str,
) -> Result<(), WeftonError> {
    {
        if sub == "add" {
            let binary = flag(args, "--runtime-binary").unwrap_or_default();
            let (digest, actor) = match record {
                Some(r) => (r.executable_sha256.clone(), r.actor.clone()),
                None => (
                    std::fs::read(&binary)
                        .map(|bytes| sha256_hex(&bytes))
                        .unwrap_or_default(),
                    flag(args, "--actor")
                        .or_else(|| context.actor.clone())
                        .unwrap_or_else(|| "human:community".to_string()),
                ),
            };
            wefton_plugins::registry::n01_runtime_ready::mark_ready(
                fs,
                &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
                    id: runtime_id,
                    plugin_version: record.map(|r| r.version.as_str()).unwrap_or("community"),
                    binary_path: &binary,
                    digest: &digest,
                    manifest: &registry_manifest(runtime_id),
                    actor: &actor,
                    tested_at: std::time::SystemTime::now(),
                    data_dir_identity: &context.data_dir.to_string_lossy(),
                    schema_hash: None,
                    source_path: None,
                    outside_sandbox: wefton_cli::cli_context::outside_sandbox(),
                },
            )?;
        } else {
            // Removal only touches an entry that has a community admission
            // (run_community already refused when none exists).
            let entries = wefton_plugins::registry::n01_registry_file::snapshot_entries(fs)?;
            let kept: Vec<JsonValue> = entries
                .into_iter()
                .filter(|entry| {
                    !matches!(entry, JsonValue::Object(fields) if fields.get("id") == Some(&JsonValue::String(runtime_id.to_string())))
                })
                .collect();
            wefton_plugins::registry::n01_registry_file::replace_registry(fs, &kept)?;
        }
        Ok(())
    }
}
