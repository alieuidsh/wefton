#[path = "n01_registry_file.rs"]
pub mod n01_registry_file;

#[path = "n01_runtime.rs"]
pub mod n01_runtime;

#[path = "n01_runtime_ready.rs"]
pub mod n01_runtime_ready;

#[path = "n01_runtime_list_store.rs"]
pub mod n01_runtime_list_store;

#[derive(Clone)]
pub struct PluginRegistry {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

pub fn plugin_registry(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::registry::PluginRegistry {
    crate::registry::PluginRegistry { _state }
}

pub fn max_scan_depth() -> u32 {
    4
}

pub fn max_tree_files() -> u32 {
    500
}

pub fn max_tree_bytes() -> u64 {
    5 * 1024 * 1024
}

pub fn record_probe(
    entry: &wefton_feature_ports::plugins::ManifestEntry,
    report: &crate::plugins_probe::CapabilityReport,
    actor: &str,
    outside_sandbox: bool,
) -> Result<wefton_feature_ports::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let fail = || n01_runtime::unavailable("invalid probe report or actor");
    // The caller supplies the sandbox verdict: this crate never reads the
    // process environment, so a person inside a sandbox cannot record.
    if report.runtime_version.trim().is_empty()
        || !(outside_sandbox
            && actor
                .strip_prefix("human:")
                .is_some_and(|name| !name.trim().is_empty()))
        || report.status != crate::plugins_probe::ReportStatus::Unverified
        || report.expires_at <= report.tested_at
        || report
            .expires_at
            .duration_since(report.tested_at)
            .map_err(|_| fail())?
            > crate::plugins_probe::max_report_lifetime()
        || !report.features.is_empty()
    {
        return Err(fail());
    }
    let seconds = report
        .tested_at
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| fail())?
        .as_secs();
    let JsonValue::Object(mut fields) = entry.manifest.clone() else {
        return Err(fail());
    };
    fields.insert(
        "probe_version".into(),
        JsonValue::String(report.runtime_version.clone()),
    );
    fields.insert(
        "probed_at_unix".into(),
        JsonValue::Number(JsonNumber::Unsigned(seconds)),
    );
    fields.insert("probed_by".into(), JsonValue::String(actor.into()));
    let mut updated = entry.clone();
    updated.manifest = JsonValue::Object(fields);
    updated.report_tested_at = Some(seconds.to_string());
    updated.report_status = Some("UNVERIFIED".into());
    Ok(updated)
}

pub fn state_dir(
    _registry: &crate::registry::PluginRegistry,
    _plugin_id: &str,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, LeaseOptions};
    n01_registry_file::inventory(_registry._state.filesystem())?
        .into_iter()
        .find(|entry| entry.id == _plugin_id)
        .ok_or_else(|| crate::n01_ready_gate::unknown_plugin_error(_plugin_id))?;
    let invalid = || wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Forbidden,
        message: "unsafe plugin state path / 外掛狀態路徑不安全".into(),
        details: Default::default(),
    };
    let mut components = std::path::Path::new(_plugin_id).components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(invalid());
    }
    let fs = _registry._state.filesystem();
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    pin.check()?;
    pin.check_parents()?;
    let identity = pin.identity().ok_or_else(invalid)?;
    if identity.kind != EntryKind::Directory {
        return Err(invalid());
    }
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: identity,
    })?;
    let parent = std::path::Path::new("plugin-state");
    let child = parent.join(_plugin_id);
    for path in [parent, child.as_path()] {
        match boundary.stat(path)? {
            Some(identity) => {
                if identity.kind != EntryKind::Directory {
                    return Err(invalid());
                }
                let lease = boundary.lease(
                    path,
                    &LeaseOptions {
                        allow_missing: false,
                        directory: true,
                    },
                )?;
                lease.check()?;
                lease.close()?;
            }
            None => {
                boundary.create_private_directory(path)?;
            }
        }
    }
    pin.close()?;
    Ok(root.join(child))
}

impl wefton_feature_ports::plugins::PluginService for PluginRegistry {
    fn manifest_inventory(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::plugins::ManifestEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        n01_registry_file::inventory(self._state.filesystem())
    }

    fn approve(
        &self,
        plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ManifestEntry,
        wefton_foundation::core_error::WeftonError,
    > {
        let entries = self.manifest_inventory()?;
        crate::n01_ready_gate::approve_entry(&entries, plugin_id)
    }

    fn probe(
        &self,
        plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ProbeReport,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(crate::plugins_probe::probe(
            &crate::plugins_probe::UncalledRunner,
            plugin_id,
            &[plugin_id.to_owned()],
            std::time::UNIX_EPOCH,
            std::time::Duration::from_secs(10),
        )
        .unwrap_err())
    }
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let registry = std::sync::Arc::new(plugin_registry(_state.state.clone()));
    wefton_feature_ports::compose::bind_service(
        _services,
        wefton_feature_ports::compose::BoundService::Plugins(registry),
    )
}
