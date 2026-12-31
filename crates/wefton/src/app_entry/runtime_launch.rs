use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, WeftonError};

use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::runtime_list::resolve::{Refusal, ResolvedIdentity, Target, resolve_launch};
use wefton_contracts::runtime_list::{LAUNCH_UNVERIFIED, SCHEMA_UNREVIEWED};
use wefton_plugins::registry::n01_runtime_list_store::read_admissions;
use wefton_state_ports::store::StatePorts;
use wefton_transports::runtime_identity::{
    identity_from_resolved_with_digest, unresolved_identity,
};
use wefton_transports::session_rpc::ReviewedCodexIdentity;
use wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for;

use super::runtime_fetch::{NoFetch, RuntimeListInputs, cached_list};

pub(crate) const CODEX_RUNTIME_ID: &str = "openai.codex";

/// A community plan is never coerced into a signed identity. Consumers
/// needing the manifest and pins receive the complete checked plan.
pub(super) enum LaunchAdmission {
    Reviewed(Box<ResolvedIdentity>),
    Community(Box<CommunityLaunchPlan>),
}

pub(super) fn resolve_plan(
    state: &dyn StatePorts,
    root: &str,
    inputs: &RuntimeListInputs,
    id: &str,
    now: std::time::SystemTime,
) -> Result<LaunchAdmission, Refusal> {
    if id.starts_with("unverified.") {
        community_launch(state, root, inputs, id, now)
            .map(Box::new)
            .map(LaunchAdmission::Community)
    } else {
        let identity = resolve_admitted(state, root, inputs, id, now)?;
        let path = registered_path(state, &identity)?;
        verify_file(&path, &identity.executable_sha256)?;
        Ok(LaunchAdmission::Reviewed(Box::new(identity)))
    }
}

pub(crate) fn registered_path(
    state: &dyn StatePorts,
    identity: &ResolvedIdentity,
) -> Result<std::path::PathBuf, Refusal> {
    let changed = || Refusal::new("runtime_binary_changed", "binary_hash");
    let entries = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .map_err(|_| changed())?;
    let mut matching = entries.iter().filter(|e| e.id == identity.runtime_id);
    let entry = matching.next().ok_or_else(changed)?;
    if matching.next().is_some()
        || entry.state != PluginState::Ready
        || entry.digest != identity.executable_sha256
        || entry.plugin_version != identity.version
    {
        return Err(changed());
    }
    let path = std::path::PathBuf::from(entry.path.as_deref().ok_or_else(changed)?);
    if !path.is_absolute() {
        return Err(changed());
    }
    Ok(path)
}

pub(crate) struct CommunityLaunchPlan {
    pub launch: wefton_contracts::runtime_list::community::CommunityLaunch,
    pub manifest: wefton_transports::acp_manifest::AcpManifest,
    pub record: Record,
}
use std::path::Path;
use wefton_contracts::runtime_list::community::CommunityAdmissionRecord as Record;
use wefton_transports::acp_manifest::{AcpManifest, ManifestSource, parse_manifest};
use wefton_transports::runtime_identity::RuntimeIdentity;
pub(crate) struct CommunityAdmission {
    pub record: Record,
    pub manifest: AcpManifest,
}

pub(crate) fn refusal(e: Refusal) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: match e.reason {
            "community_login_required" => format!(
                "Sign in with {} / 請使用此命令登入社群執行環境",
                wefton_sign_in::signin_login::start_runtime_login(&e.field).unwrap_or_default()
            ),
            "community_login_reserved" if e.field.starts_with("~/") => format!(
                "Cannot verify {}. Please repair or remove the broken link / 無法驗證 {}，請修復或移除失效的連結",
                e.field, e.field
            ),
            _ => format!(
                "Runtime admission failed [{}], check or re-add this runtime / 執行環境驗證失敗，請檢查或重新加入",
                e.reason
            ),
        },
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(e.reason.into()),
        )]
        .into(),
    }
}
fn invalid() -> Refusal {
    Refusal::new(LAUNCH_UNVERIFIED, "community_admission")
}
fn verify_file(path: &Path, hash: &str) -> Result<(), Refusal> {
    let changed = || Refusal::new("runtime_binary_changed", "binary_hash");
    if !path.is_absolute() {
        return Err(changed());
    }
    // A linked program resolves first; the shape and hash below judge
    // the real file, never the link.
    let real = path.canonicalize().map_err(|_| changed())?;
    if !real.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(changed());
    }
    let mut file = std::fs::File::open(&real).map_err(|_| changed())?;
    if super::startup_probe::hash_reader(&mut file).map_err(|_| changed())? != hash {
        return Err(changed());
    }
    Ok(())
}
pub(crate) fn executable(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        path.is_file() && accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
    }
    #[cfg(not(target_os = "linux"))]
    path.is_file()
}

pub(crate) fn index(
    root: &Path,
) -> Result<std::collections::BTreeMap<String, serde_json::Value>, Refusal> {
    let bytes = match std::fs::read(root.join("community-admissions.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(_) => return Err(invalid()),
    };
    let mut out = std::collections::BTreeMap::new();
    for row in serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).map_err(|_| invalid())? {
        let id = row["runtime_id"]
            .as_str()
            .filter(|id| wefton_transports::acp_manifest::valid_community_id(id))
            .ok_or_else(invalid)?
            .to_owned();
        if out.insert(id, row).is_some() {
            return Err(invalid());
        }
    }
    Ok(out)
}
fn parse_record(row: serde_json::Value) -> Result<Record, Refusal> {
    wefton_contracts::runtime_list::community::parse_community_admissions(
        &serde_json::to_vec(&[row]).map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())?
    .pop()
    .ok_or_else(invalid)
}
// Registration and catalog composition are advisory. Only load_admission
// can authorize the selected row, and masks use every indexed manifest.
pub(crate) fn records(root: &Path) -> Result<Vec<Record>, Refusal> {
    Ok(index(root)?
        .into_values()
        .filter_map(|row| parse_record(row).ok())
        .collect())
}
pub(crate) fn load_admission(root: &Path, id: &str) -> Result<CommunityAdmission, Refusal> {
    let record = parse_record(index(root)?.remove(id).ok_or_else(invalid)?)?;
    if record.os != std::env::consts::OS
        || record.arch != std::env::consts::ARCH
        || Path::new(&record.data_dir_identity) != root
        || super::runtime_fetch::machine_id().as_ref() != Some(&record.machine_id)
    {
        return Err(invalid());
    }
    let fs =
        wefton_host_state::fs_boundary::host_filesystem_adapter(root).map_err(|_| invalid())?;
    let entries =
        wefton_plugins::registry::n01_registry_file::inventory(&fs).map_err(|_| invalid())?;
    let mut matching = entries.iter().filter(|e| e.id == id);
    let ready = matching.next().ok_or_else(invalid)?;
    if matching.next().is_some()
        || ready.state != PluginState::Ready
        || ready.path.as_ref() != Some(&record.binary_path)
        || ready.digest != record.executable_sha256
        || ready.plugin_version != record.version
        || ready.data_dir_identity() != Some(&record.data_dir_identity)
    {
        return Err(invalid());
    }

    let changed = || Refusal::new("runtime_binary_changed", "binary_hash");
    let binary = Path::new(&record.binary_path);
    if !executable(binary) {
        return Err(changed());
    }
    verify_file(binary, &record.executable_sha256)?;
    let parent = binary.parent().ok_or_else(changed)?;
    for (rel, hash) in &record.pinned_files {
        verify_file(&parent.join(rel), hash)?;
    }
    let manifest = checked_manifest(root, id, &record.manifest_sha256)?;
    // The agent-name check stays for community runtimes: their record
    // carries a self-reported hash with no signature and no vendor
    // list behind it, so they are NOT known by hash, and the recorded
    // name still binds the record to its manifest. Reviewed runtimes
    // (known by hash and signature) compare the name with nothing.
    if manifest.id != id
        || manifest
            .launch
            .pinned_files
            .iter()
            .ne(record.pinned_files.iter().map(|(p, _)| p))
        || !manifest.agent_names.contains(&record.agent_name)
        || !manifest
            .launch
            .acp_protocol_versions
            .contains(&record.protocol_version)
    {
        return Err(changed());
    }
    wefton_transports::acp_manifest::version_supported(&manifest, &record.version)
        .map_err(|_| invalid())?;
    Ok(CommunityAdmission { record, manifest })
}

pub(super) fn catalog_manifest(root: &Path, record: &Record) -> Result<AcpManifest, Refusal> {
    checked_manifest(root, &record.runtime_id, &record.manifest_sha256)
}
fn checked_manifest(root: &Path, id: &str, digest: &str) -> Result<AcpManifest, Refusal> {
    use sha2::{Digest, Sha256};
    let changed = || Refusal::new("community_manifest_changed", "manifest");
    let slug = id.strip_prefix("unverified.").ok_or_else(invalid)?;
    let path = root.join("runtimes/community").join(format!("{slug}.json"));
    let text = std::fs::read_to_string(&path).map_err(|_| changed())?;
    if path.canonicalize().map_err(|_| changed())? != path
        || Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != digest
    {
        return Err(changed());
    }
    let manifest = parse_manifest(&text, ManifestSource::DataDir).map_err(|_| changed())?;

    if manifest.id != id {
        return Err(changed());
    }
    Ok(manifest)
}
// A legacy row may have no binary path. Its scoped manifest digest
// still reserves login directories until explicit removal.
pub(super) fn mask_manifests(
    root: &Path,
    except: Option<&str>,
) -> Result<Vec<AcpManifest>, Refusal> {
    let machine = super::runtime_fetch::machine_id();
    index(root)?
        .into_iter()
        .filter(|(id, _)| Some(id.as_str()) != except)
        .map(|(id, row)| {
            if row["os"] != std::env::consts::OS
                || row["arch"] != std::env::consts::ARCH
                || row["data_dir_identity"].as_str().map(Path::new) != Some(root)
                || row["machine_id"].as_str() != Some(machine.as_deref().ok_or_else(invalid)?)
            {
                return Err(invalid());
            }
            checked_manifest(
                root,
                &id,
                row["manifest_sha256"].as_str().ok_or_else(invalid)?,
            )
        })
        .collect()
}

impl CommunityLaunchPlan {
    pub(super) fn identity(&self) -> RuntimeIdentity {
        record_identity(&self.record)
    }
}
pub(super) fn record_identity(r: &Record) -> RuntimeIdentity {
    RuntimeIdentity {
        runtime_id: r.runtime_id.clone(),
        runtime_version: r.version.clone(),
        os: r.os.clone(),
        arch: r.arch.clone(),
        binary_hash: r.executable_sha256.clone(),
        schema_hash: Some(r.manifest_sha256.clone()),
        protocol_id: None,
    }
}
pub(crate) fn checked_plan(
    state: &dyn StatePorts,
    root: &str,
    id: &str,
    now: std::time::SystemTime,
) -> Result<CommunityLaunchPlan, WeftonError> {
    match resolve_plan(
        state,
        root,
        &RuntimeListInputs::try_production(Arc::new(NoFetch))?,
        id,
        now,
    )
    .map_err(refusal)?
    {
        LaunchAdmission::Community(plan) => {
            super::runtime_reporting::require_health(Path::new(root), &plan.manifest)?;
            Ok(*plan)
        }
        LaunchAdmission::Reviewed(_) => Err(refusal(invalid())),
    }
}
pub(super) fn signed_acp(
    state: &dyn StatePorts,
    root: &str,
    id: &str,
    now: std::time::SystemTime,
) -> Option<RuntimeIdentity> {
    match id {
        "github.copilot" => signed_copilot_identity(state, root, now),
        "xai.grok" => signed_identity_for(
            state,
            root,
            id,
            wefton_transports::xport_native_rpc::codex_contract::GROK_ACP_PROTOCOL_ID,
            now,
        ),
        _ => None,
    }
}
/// Why [`signed_acp`] gave no identity, for the message to the person.
pub(super) fn unsigned_reason(
    state: &dyn StatePorts,
    root: &str,
    id: &str,
    now: std::time::SystemTime,
) -> String {
    let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
    match resolve_admitted(state, root, &inputs, id, now) {
        Err(refusal) => format!("{} field={}", refusal.reason, refusal.field),
        Ok(admitted) => format!(
            "admission {:?}, protocol {}, or no reviewed schema in the registry",
            admitted.admission, admitted.protocol_id
        ),
    }
}

pub(crate) fn community_identity(
    data_dir_identity: &str,
    inputs: &RuntimeListInputs,
    effective: &wefton_contracts::runtime_list::document::ListDocument,
    runtime_id: &str,
) -> Result<CommunityLaunchPlan, Refusal> {
    // The loader verifies registry, manifest and executable evidence together.
    let admission = load_admission(std::path::Path::new(data_dir_identity), runtime_id)?;
    let record = &admission.record;

    let executable_sha256 = record.executable_sha256.clone();
    let manifest_sha256 = record.manifest_sha256.clone();
    let pinned_files = record.pinned_files.clone();
    // Signed-list decisions come from the effective (cached merged) list:
    // deny by id or hash, promotion by id OR by executable hash.
    let denied = effective.deny.iter().any(|rule| {
        rule.matches(runtime_id, &record.version, &executable_sha256)
            || rule.matches("unverified.any", &record.version, &executable_sha256)
    });
    let now_verified = effective.block(runtime_id).is_some()
        || effective.clis.iter().any(|cli| {
            cli.versions.iter().any(|version| {
                version
                    .platforms
                    .iter()
                    .any(|row| row.executable.sha256 == executable_sha256)
            })
        });
    let current = wefton_contracts::runtime_list::community::CommunityLaunchCurrent {
        runtime_id: runtime_id.to_owned(),
        os: inputs.os.to_owned(),
        arch: inputs.arch.to_owned(),
        data_dir_identity: data_dir_identity.to_owned(),
        machine_id: inputs.machine_id.clone().unwrap_or_default(),
        executable_sha256: executable_sha256.clone(),
        pinned_files,
        manifest_sha256,
        denied,
        now_verified,
    };
    let launch =
        wefton_contracts::runtime_list::community::resolve_community_launch(record, &current)
            .map_err(|refusal| Refusal::new(refusal.reason, "community_admission"))?;
    Ok(CommunityLaunchPlan {
        launch,
        manifest: admission.manifest,
        record: admission.record,
    })
}

/// Dispatch entry for community runtimes: returns the
/// launch plan (identity + manifest + binary) or the live refusal.
pub(crate) fn community_launch(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    inputs: &RuntimeListInputs,
    runtime_id: &str,
    now: std::time::SystemTime,
) -> Result<CommunityLaunchPlan, Refusal> {
    let list = cached_list(inputs, state, now)?;
    let plan = community_identity(data_dir_identity, inputs, &list, runtime_id)?;
    #[cfg(target_os = "linux")]
    if plan.manifest.login.linux_dir.is_some() {
        let root = Path::new(data_dir_identity);
        wefton_host_state::community_store::existing(root, runtime_id)
            .map_err(|reason| Refusal::new(reason, runtime_id))?;
    }
    Ok(plan)
}

/// Hash-checked admitted community manifests for mask inputs.
/// An unreadable or changed admitted manifest refuses (no silent skip).
pub(crate) fn admitted_community_manifests(
    data_dir_identity: &str,
) -> Result<Vec<wefton_transports::acp_manifest::AcpManifest>, WeftonError> {
    // Masks use lexical, hash-checked guest names.
    mask_manifests(Path::new(data_dir_identity), None).map_err(refusal)
}

pub(crate) fn resolve_admitted(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    inputs: &RuntimeListInputs,
    runtime_id: &str,
    now: std::time::SystemTime,
) -> Result<ResolvedIdentity, Refusal> {
    let list = cached_list(inputs, state, now)?;
    resolve_admitted_from_list(state, data_dir_identity, inputs, runtime_id, &list)
}

pub(crate) fn resolve_admitted_from_list(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    inputs: &RuntimeListInputs,
    runtime_id: &str,
    list: &wefton_contracts::runtime_list::document::ListDocument,
) -> Result<ResolvedIdentity, Refusal> {
    let fs = state.filesystem();
    if runtime_id.starts_with("unverified.") {
        return Err(invalid());
    }
    let unreadable = |_| Refusal::new(LAUNCH_UNVERIFIED, "registry");
    let ready = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .map_err(unreadable)?
        .into_iter()
        .find(|entry| entry.id == runtime_id && entry.state == PluginState::Ready)
        .ok_or_else(|| Refusal::new(LAUNCH_UNVERIFIED, "runtime_binary"))?;
    if let Some(stored) = ready.data_dir_identity()
        && !stored.is_empty()
        && stored != data_dir_identity
    {
        return Err(Refusal::new(LAUNCH_UNVERIFIED, "binary_hash"));
    }
    let digest = ready.digest.clone();
    let records = read_admissions(fs).map_err(|_| Refusal::new(LAUNCH_UNVERIFIED, "admission"))?;
    resolve_launch(
        list,
        &records,
        &inputs.npm_keys,
        data_dir_identity,
        inputs.machine_id.as_deref(),
        &Target {
            runtime_id,
            os: inputs.os,
            arch: inputs.arch,
        },
        &digest,
        &|protocol| protocol_contract_for(protocol).is_some(),
    )
    .and_then(|resolved| {
        if protocol_contract_for(&resolved.protocol_id).is_some() {
            Ok(resolved)
        } else {
            Err(Refusal::new(SCHEMA_UNREVIEWED, "protocol_id"))
        }
    })
}

pub(crate) fn admitted_identity_with(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    inputs: &RuntimeListInputs,
) -> ReviewedCodexIdentity {
    match resolve_admitted(
        state,
        data_dir_identity,
        inputs,
        CODEX_RUNTIME_ID,
        std::time::SystemTime::now(),
    ) {
        Ok(resolved) => {
            let digest = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
                .ok()
                .and_then(|entries| {
                    entries
                        .into_iter()
                        .find(|entry| {
                            entry.id == CODEX_RUNTIME_ID && entry.state == PluginState::Ready
                        })
                        .and_then(|entry| entry.schema_hash().map(str::to_owned))
                });
            identity_from_resolved_with_digest(&resolved, digest.as_deref())
        }
        Err(_) => unresolved_identity(CODEX_RUNTIME_ID),
    }
}

pub(crate) fn admitted_identity(
    state: &dyn StatePorts,
    data_dir_identity: &str,
) -> ReviewedCodexIdentity {
    #[cfg(test)]
    if let Some(found) = crate::app_entry_tests::reviewed_identity(data_dir_identity) {
        return found;
    }
    admitted_identity_with(
        state,
        data_dir_identity,
        &RuntimeListInputs::production(Arc::new(NoFetch)),
    )
}

pub(crate) fn backend_identity(
    state: &dyn StatePorts,
    data_dir_identity: &str,
) -> ReviewedCodexIdentity {
    admitted_identity_with(
        state,
        data_dir_identity,
        &RuntimeListInputs::production(Arc::new(NoFetch)),
    )
}

pub(super) fn signed_muse_identity(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    now: std::time::SystemTime,
) -> Option<wefton_transports::runtime_identity::RuntimeIdentity> {
    use wefton_transports::xport_native_rpc::codex_contract::MUSE_PROTOCOL_ID;
    signed_identity_for(
        state,
        data_dir_identity,
        wefton_transports::meta_muse::muse_runtime_id(),
        MUSE_PROTOCOL_ID,
        now,
    )
}

#[cfg(target_os = "linux")]
pub(super) fn signed_print_identity(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    runtime: &str,
    now: std::time::SystemTime,
) -> Option<wefton_transports::runtime_identity::RuntimeIdentity> {
    match runtime {
        "meta.muse" => signed_muse_identity(state, data_dir_identity, now),
        "google.agy" => signed_identity_for(
            state,
            data_dir_identity,
            runtime,
            wefton_transports::xport_native_rpc::codex_contract::AGY_PROTOCOL_ID,
            now,
        ),
        "pi.pi" => signed_identity_for(
            state,
            data_dir_identity,
            runtime,
            wefton_transports::xport_native_rpc::codex_contract::PI_PROTOCOL_ID,
            now,
        ),
        _ => None,
    }
}

/// The Copilot ACP identity admitted by [`resolve_admitted`] from a signed
/// runtime-list row or the vendor's verified registry signature, at or above
/// the version floor; `None` on any refusal (unconfirmed or user-confirmed
/// file, below-floor version, wrong or unreviewed protocol).
pub(super) fn signed_copilot_identity(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    now: std::time::SystemTime,
) -> Option<wefton_transports::runtime_identity::RuntimeIdentity> {
    use wefton_transports::xport_native_rpc::codex_contract::COPILOT_ACP_PROTOCOL_ID;
    signed_identity_for(
        state,
        data_dir_identity,
        "github.copilot",
        COPILOT_ACP_PROTOCOL_ID,
        now,
    )
}

fn signed_identity_for(
    state: &dyn StatePorts,
    data_dir_identity: &str,
    runtime_id: &str,
    protocol_id: &str,
    now: std::time::SystemTime,
) -> Option<wefton_transports::runtime_identity::RuntimeIdentity> {
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
    let admitted = resolve_admitted(state, data_dir_identity, &inputs, runtime_id, now).ok()?;
    // A signed row, or the vendor's own signature verified at admission. A
    // runtime the user confirmed without vendor evidence is never launched
    // through these protocol paths.
    if !matches!(
        admitted.admission,
        AdmissionKind::Signed | AdmissionKind::LocalVerified
    ) || admitted.protocol_id != protocol_id
    {
        return None;
    }
    let inventory =
        wefton_plugins::registry::n01_registry_file::inventory(state.filesystem()).ok()?;
    let ready = inventory
        .iter()
        .find(|entry| entry.id == runtime_id && entry.state == PluginState::Ready)?;
    let schema = ready.schema_hash()?.to_owned();
    Some(wefton_transports::runtime_identity::RuntimeIdentity {
        runtime_id: admitted.runtime_id,
        runtime_version: admitted.version,
        os: inputs.os.to_owned(),
        arch: inputs.arch.to_owned(),
        binary_hash: admitted.executable_sha256,
        schema_hash: Some(schema),
        protocol_id: Some(admitted.protocol_id),
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn empty_community_masks_leave_reviewed_launches_alone() {
    if let Ok(root) = std::env::var("WEFTON_TEST_EMPTY_COMMUNITY_ROOT") {
        assert!(admitted_community_manifests(&root).unwrap().is_empty());
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("missing", home.path().join(".aws")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("HOME", home.path())
        .env("WEFTON_TEST_EMPTY_COMMUNITY_ROOT", data.path())
        .arg("empty_community_masks_leave_reviewed_launches_alone")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 passed"),
        "{report}"
    );
}
