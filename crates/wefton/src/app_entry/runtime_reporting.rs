//! Report only admission evidence resolved for the current installation.
use super::{
    runtime_fetch::{NoFetch, RuntimeListInputs},
    runtime_launch,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::SystemTime};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;
use wefton_transports::acp_manifest::{
    AcpManifest, community_warning, manifest_for, runtime_tier, tier_label,
};

pub(crate) fn admission(state: &dyn StatePorts, id: &str) -> Result<Option<String>, WeftonError> {
    let root = state.filesystem().bound_data_root()?;
    let now = SystemTime::now();
    use runtime_launch::LaunchAdmission;
    let inputs = RuntimeListInputs::try_production(Arc::new(NoFetch))?;
    match runtime_launch::resolve_plan(state, &root.to_string_lossy(), &inputs, id, now) {
        Ok(LaunchAdmission::Community(plan)) => {
            require_health(&root, &plan.manifest)?;
            Ok(Some(plan.launch.admission.into()))
        }
        Ok(LaunchAdmission::Reviewed(identity)) => Ok(Some(identity.admission.as_str().into())),
        Err(error) => {
            if error.reason == "runtime_binary_changed"
                || id.starts_with("unverified.")
                || wefton_plugins::registry::n01_runtime_list_store::read_admissions(
                    state.filesystem(),
                )?
                .iter()
                .any(|row| row.runtime_id == id)
            {
                if error.reason == "runtime_binary_changed" {
                    // The CLI on disk is no longer the stored one: something
                    // new that the next look must pick up.
                    super::list_look::note_look_event(state, now);
                }
                Err(runtime_launch::refusal(error))
            } else {
                // Native legacy rows may be listed without an admission.
                // Never invent a tier or assume the executable is signed.
                Ok(None)
            }
        }
    }
}
use wefton_contracts::runtime_list::community as community_rules;

pub(crate) fn label(id: &str, admission: &str) -> Value {
    let Some(tier) = runtime_tier(id, Some(admission)) else {
        return Value::Null;
    };
    let mut value = json!({"runtime_tier":tier_label(tier),"runtime_admission":admission});
    if admission == "community" {
        let (en, zh) = community_warning();
        value["warning_en"] = en.into();
        value["warning_zh_tw"] = zh.into();
        value["reach_en"] = community_rules::COMMUNITY_CONSENT.into();
        value["reach_zh_tw"] = community_rules::COMMUNITY_CONSENT_ZH_TW.into();
    }
    value
}

pub fn agent_labels(
    state: &dyn StatePorts,
    project: &str,
    agent: &str,
    community_only: bool,
) -> Result<Value, WeftonError> {
    let Some(row) = state.project_store(project)?.get("agents", agent)? else {
        return Ok(Value::Null);
    };
    let Some(JsonValue::String(id)) = row.fields.get("runtimePluginId") else {
        return Ok(Value::Null);
    };
    if community_only && !id.starts_with("unverified.") {
        // Native session preflight owns its existing binary_hash diagnostic.
        return Ok(Value::Null);
    }
    Ok(admission(state, id)?.map_or(Value::Null, |value| label(id, &value)))
}

pub(crate) fn annotate(raw: String, labels: Value) -> Result<String, WeftonError> {
    let Value::Object(extra) = labels else {
        return Ok(raw);
    };
    if extra.is_empty() {
        return Ok(raw);
    }
    let mut json: Value = serde_json::from_str(&raw).map_err(|_| invalid())?;
    if let Some(admissions) = extra.get("runtime_admissions").and_then(Value::as_array) {
        for key in ["rows", "runtimes", "runtimeAdmission"] {
            if let Some(rows) = json.get_mut(key).and_then(Value::as_array_mut) {
                for row in rows {
                    let id = row
                        .get("runtime")
                        .or_else(|| row.get("runtime_id"))
                        .or_else(|| row.get("runtimeId"))
                        .and_then(Value::as_str);
                    if let Some(id) = id
                        && let Some(match_row) = admissions.iter().find(|r| r["runtime_id"] == id)
                        && let Some(labels) = match_row.as_object()
                    {
                        let map = row.as_object_mut().ok_or_else(invalid)?;
                        for (key, value) in labels {
                            if key != "runtime_id" {
                                map.insert(key.clone(), value.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    json.as_object_mut().ok_or_else(invalid)?.extend(extra);
    Ok(json.to_string())
}
fn invalid() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: "Invalid runtime report / 執行環境報告無效".into(),
        details: Default::default(),
    }
}
pub(crate) fn inventory(state: &dyn StatePorts) -> Result<Value, WeftonError> {
    let root = state.filesystem().bound_data_root()?;
    let registered = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for id in super::dispatch_choice::ready_runtimes(state.filesystem())? {
        let (mut row, manifest, binding) = if id.starts_with("unverified.") {
            let inputs = RuntimeListInputs::try_production(Arc::new(NoFetch))?;
            match runtime_launch::community_launch(
                state,
                &root.to_string_lossy(),
                &inputs,
                &id,
                SystemTime::now(),
            ) {
                Ok(plan) => (
                    label(&id, plan.launch.admission),
                    Some(plan.manifest),
                    Some(plan.launch.evidence_hash),
                ),
                Err(e) => {
                    rows.push(json!({"runtime_id":id,"ready":false,"reason":e.reason}));
                    continue;
                }
            }
        } else {
            let Some(value) = admission(state, &id)? else {
                continue;
            };
            (
                label(&id, &value),
                manifest_for(&id),
                registered_hash(&root, &id),
            )
        };
        if let Some(m) = &manifest
            && wefton_transports::acp_manifest::quota_state(m) == "unsupported"
        {
            let (en, zh) = wefton_transports::acp_manifest::quota_unsupported_label();
            row["quota_reason"] = en.into();
            row["quota_zh_tw"] = zh.into();
        }
        if let Some(m) = manifest {
            annotate_health(&root, &m, binding.as_deref(), &mut row);
        }
        row["runtime_id"] = id.clone().into();
        if let Some(entry) = registered.iter().find(|entry| entry.id == id) {
            row["version"] = entry.plugin_version.clone().into();
            let (age, wait) = version_wait(state.filesystem(), &root, entry, SystemTime::now());
            row["version_age_days"] = age.map_or(Value::Null, Into::into);
            row["update_waits"] = wait;
        }
        rows.push(row);
    }
    if rows.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(json!({"runtime_admissions":rows}))
    }
}
pub(crate) fn warning(value: &Value) -> String {
    let mut warning = String::new();
    if let Some(rows) = value["runtime_admissions"].as_array() {
        for row in rows {
            if let Some(en) = row["warning_en"].as_str() {
                warning.push_str(&format!(
                    "\n{} (community / unverified) {en} / {}",
                    row["runtime_id"].as_str().unwrap_or_default(),
                    row["warning_zh_tw"].as_str().unwrap_or_default()
                ));
            }
        }
    }
    warning
}

use wefton_sign_in::login_health::{LoginPresence, ProbeOutcome};

fn registered_hash(root: &Path, id: &str) -> Option<String> {
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).ok()?;
    wefton_plugins::registry::n01_registry_file::inventory(&fs)
        .ok()?
        .into_iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.digest)
}

fn check_inputs(root: &Path, id: &str) -> Option<(AcpManifest, Option<String>)> {
    if id.starts_with("unverified.") {
        let plan = runtime_launch::load_admission(root, id).ok()?;
        let bytes =
            wefton_contracts::runtime_list::community::render_community_admissions(&[plan.record]);
        Some((plan.manifest, Some(wefton_foundation::sha256_hex(&bytes))))
    } else {
        Some((manifest_for(id)?, registered_hash(root, id)))
    }
}
pub(crate) fn health(root: &Path, id: &str) -> Option<(ProbeOutcome, String)> {
    let (m, key) = check_inputs(root, id)?;
    Some((evaluate(root, &m, key.as_deref())?, m.login.hint))
}

/// Current file or environment evidence. ACP authentication is established at open.
#[cfg(target_os = "linux")]
pub(super) fn sign_in_presence(root: &Path, id: &str) -> Option<ProbeOutcome> {
    let (manifest, _) = check_inputs(root, id)?;
    evaluate(root, &manifest, None)
}

pub fn doctor_health(root: &Path, id: &str, row: &mut Value) {
    if let Some((m, key)) = check_inputs(root, id) {
        annotate_health(root, &m, key.as_deref(), row);
    }
}

fn annotate_health(root: &Path, m: &AcpManifest, binding: Option<&str>, row: &mut Value) {
    let Some(outcome) = evaluate(root, m, binding) else {
        return;
    };
    row["login_health"] = outcome.class().into();
    if outcome.class() != "ok" {
        row["login_hint"] = m.login.hint.clone().into();
    }
    let blocked = m.login.check.kind != "acp_auth" && matches!(outcome, ProbeOutcome::NotLoggedIn);
    row["ready"] = (!blocked).into();
    if blocked {
        row["reason"] = "acp_auth_required".into();
    }
}

pub(super) fn require_health(root: &Path, m: &AcpManifest) -> Result<(), WeftonError> {
    if m.login.check.kind != "acp_auth"
        && matches!(evaluate(root, m, None), Some(ProbeOutcome::NotLoggedIn))
    {
        return Err(super::spawn_preflight::reason(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "acp_auth_required",
            &format!("Sign in required / 需要登入 {}", m.login.hint),
        ));
    }
    Ok(())
}

fn evaluate(root: &Path, m: &AcpManifest, binding: Option<&str>) -> Option<ProbeOutcome> {
    let check = &m.login.check;
    let target = &check.command;
    let mut presence = LoginPresence::default();
    match check.kind.as_str() {
        "file_exists" => {
            presence.file_exists = Some(
                (|| {
                    let relative = wefton_transports::acp_manifest::login_relative_dir(m)?;
                    let dir = if m.tier == wefton_transports::acp_manifest::Tier::Community {
                        #[cfg(target_os = "linux")]
                        {
                            wefton_host_state::community_store::existing(root, &m.id).ok()?
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            return None;
                        }
                    } else {
                        std::env::home_dir()?.canonicalize().ok()?.join(relative)
                    };
                    let path = dir.join(target);
                    Some(
                        dir.canonicalize().ok()? == dir
                            && path.canonicalize().ok()? == path
                            && path.starts_with(&dir)
                            && path.is_file(),
                    )
                })()
                .unwrap_or(false),
            )
        }
        "env_present" => presence.env_present = Some(std::env::var_os(target).is_some()),
        "acp_auth" => {
            presence.last_open_auth_ok = binding.and_then(|b| {
                wefton_transports::acp_manifest::publication::last_open(root, &m.id, b)
            });
        }
        _ => return None,
    }
    Some(presence.for_check(&check.kind, &m.login.hint))
}

pub(crate) fn record_assignment(
    store: &dyn wefton_state_ports::store::StorePort,
    agent: &str,
    runtime: &str,
    admission: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::InsertRecord;
    if let Some(old) = store.get("agent-admissions", agent)? {
        return if old.fields.get("runtimeId") == Some(&JsonValue::String(runtime.into())) {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let mut fields =
        std::collections::BTreeMap::from([("runtimeId".into(), JsonValue::String(runtime.into()))]);
    if let Value::Object(labels) = label(runtime, admission) {
        for (k, v) in labels {
            if let Value::String(v) = v {
                fields.insert(k, JsonValue::String(v));
            }
        }
    }
    store.insert(
        "agent-admissions",
        &InsertRecord {
            id: agent.into(),
            fields,
        },
    )?;
    Ok(())
}

/// Whole days since the ready binary landed on disk, from its mtime.
/// Offline-safe; `None` when the file or its time cannot be read.
pub(crate) fn version_age_days(path: Option<&str>, now: SystemTime) -> Option<u64> {
    let meta = std::fs::symlink_metadata(Path::new(path?)).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    Some(now.duration_since(modified).unwrap_or_default().as_secs() / 86_400)
}

/// The pending update one runtime waits for, from its persisted
/// sighting. A sighting of the running version is already installed;
/// anything else waits with its reason. Pure over the sighting so the
/// rule is testable without a filesystem.
pub(crate) fn wait_for_sight(
    sight: Option<&wefton_contracts::runtime_list::look::RowSight>,
    current: &str,
) -> Value {
    let Some(sight) = sight else {
        return Value::Null;
    };
    if sight.version == current {
        return Value::Null;
    }
    let reason = if sight.confirmed {
        "installs_next_maintenance"
    } else {
        "awaiting_second_look"
    };
    json!({
        "version": sight.version,
        "reason": reason,
        "first_seen": sight.first_seen,
    })
}

/// Version, age and pending-update wait for one ready runtime, for
/// status and doctor rows. Every read is local; missing data leaves
/// the field null instead of failing the report.
pub(crate) fn version_wait(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    root: &Path,
    entry: &wefton_feature_ports::plugins::ManifestEntry,
    now: SystemTime,
) -> (Option<u64>, Value) {
    let age = version_age_days(entry.path.as_deref(), now);
    if !super::runtime_install::wefton_owned(root, &entry.id, entry) {
        return (age, Value::Null);
    }
    let sight = wefton_plugins::registry::n01_runtime_list_store::read_look(fs)
        .ok()
        .and_then(|file| file.rows.get(&entry.id).cloned());
    (age, wait_for_sight(sight.as_ref(), &entry.plugin_version))
}

/// One human line per runtime that waits for an update, for
/// `status --human`. Quiet when everything is current.
pub(crate) fn human_update_waits(value: &Value) -> String {
    let Some(rows) = value.get("runtime_admissions").and_then(Value::as_array) else {
        return String::new();
    };
    let mut text = String::new();
    for row in rows {
        let (Some(id), Some(wait)) = (
            row.get("runtime_id").and_then(Value::as_str),
            row.get("update_waits"),
        ) else {
            continue;
        };
        let (Some(version), Some(reason)) = (
            wait.get("version").and_then(Value::as_str),
            wait.get("reason").and_then(Value::as_str),
        ) else {
            continue;
        };
        let why = match reason {
            "awaiting_second_look" => "second confirming look pending / 等待第二次一致確認",
            "installs_next_maintenance" => "installs at next maintenance / 將在下次維護時安裝",
            _ => reason,
        };
        text.push_str(&format!(
            "\nCLI update waiting / CLI 更新等待中: {id} {version} ({why})"
        ));
    }
    text
}

#[cfg(test)]
mod version_wait_tests {
    use super::*;
    use wefton_contracts::runtime_list::look::RowSight;

    fn sight(version: &str, confirmed: bool) -> RowSight {
        RowSight {
            version: version.into(),
            url: "https://example.invalid/x".into(),
            size: 8,
            sri: "sha512-qq".into(),
            first_seen: 100,
            last_seen: 200,
            confirmed,
            last_difference: None,
        }
    }

    #[test]
    fn waits_name_their_reason_and_current_is_quiet() {
        assert_eq!(wait_for_sight(None, "1.0.0"), Value::Null);
        assert_eq!(
            wait_for_sight(Some(&sight("1.0.0", true)), "1.0.0"),
            Value::Null
        );
        let wait = wait_for_sight(Some(&sight("1.1.0", false)), "1.0.0");
        assert_eq!(wait["version"], Value::String("1.1.0".into()));
        assert_eq!(wait["reason"], Value::String("awaiting_second_look".into()));
        let wait = wait_for_sight(Some(&sight("1.1.0", true)), "1.0.0");
        assert_eq!(
            wait["reason"],
            Value::String("installs_next_maintenance".into())
        );
    }

    #[test]
    fn age_counts_whole_days_from_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cli");
        std::fs::write(&file, b"x").unwrap();
        let now = SystemTime::now() + std::time::Duration::from_secs(3 * 86_400 + 10);
        assert_eq!(version_age_days(Some(file.to_str().unwrap()), now), Some(3));
        assert_eq!(version_age_days(None, now), None);
        assert_eq!(
            version_age_days(Some(dir.path().join("missing").to_str().unwrap()), now),
            None
        );
    }

    #[test]
    fn human_line_lists_only_waiting_runtimes() {
        let value = json!({
            "runtime_admissions": [
                {"runtime_id": "openai.codex", "update_waits": null},
                {"runtime_id": "meta.muse", "update_waits": {"version": "2.1.0", "reason": "awaiting_second_look"}},
            ],
        });
        let text = human_update_waits(&value);
        assert!(text.contains("meta.muse"));
        assert!(text.contains("2.1.0"));
        assert!(!text.contains("openai.codex"));
        assert_eq!(human_update_waits(&json!({})), "");
    }
}
