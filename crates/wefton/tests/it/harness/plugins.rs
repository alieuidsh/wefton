#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use wefton_execution_ports::transport::TransportPort;
#[cfg(target_os = "linux")]
use wefton_feature_ports::plugins::PluginService;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    pub fn runtime_transports(&self) -> Vec<Arc<dyn TransportPort>> {
        self.execution_inputs().transports.clone()
    }

    pub fn routed_runtime_id(&self, runtime_id: &str) -> Result<String, WeftonError> {
        let transports = self.runtime_transports();
        let selected =
            wefton_sessions::session_command::transport_map::select(&transports, runtime_id)?;
        Ok(selected.runtime_id().unwrap_or_default().to_owned())
    }

    pub fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        self.handles().manifest_inventory()
    }

    pub fn seed_runtime(&self, runtime_id: &str) {
        use std::time::{Duration, UNIX_EPOCH};
        let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
            &format!(
                r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{runtime_id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
            ),
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .expect("harness manifest parses");
        let runtime = wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: runtime_id,
            plugin_version: "0.163.0",
            binary_path: "/opt/codex/bin/codex",
            digest: "abc123",
            manifest: &manifest,
            actor: "human:operator",
            tested_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        };
        wefton_plugins::registry::n01_runtime_ready::mark_ready(
            self.state_inputs().state.filesystem(),
            &runtime,
        )
        .expect("harness mark_ready");
    }
}
