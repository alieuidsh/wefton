#[derive(Debug, Clone, PartialEq)]
pub struct ManifestEntry {
    pub id: String,
    pub state: wefton_contracts::proto_vocab::PluginState,
    pub path: Option<String>,
    pub plugin_version: String,
    pub digest: String,
    pub command: Option<String>,
    pub serve: bool,
    pub report_tested_at: Option<String>,
    pub report_status: Option<String>,
    pub fixture: bool,
    pub manifest: wefton_foundation::core_error::JsonValue,
}

impl ManifestEntry {
    pub fn data_dir_identity(&self) -> Option<&str> {
        match &self.manifest {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                match fields.get("data_dir_identity") {
                    Some(wefton_foundation::core_error::JsonValue::String(value)) => {
                        Some(value.as_str())
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn schema_hash(&self) -> Option<&str> {
        match &self.manifest {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                match fields.get("schema_hash") {
                    Some(wefton_foundation::core_error::JsonValue::String(value)) => {
                        Some(value.as_str())
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The file the ready copy was verified from, when the runtime runs
    /// from a private snapshot. Entries written before the installer
    /// tracked sources have none.
    pub fn source_path(&self) -> Option<&str> {
        match &self.manifest {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                match fields.get("source_path") {
                    Some(wefton_foundation::core_error::JsonValue::String(value)) => {
                        Some(value.as_str())
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub plugin_id: String,
    pub state: wefton_contracts::proto_vocab::PluginState,
    pub status: Option<String>,
    pub tested_at: Option<String>,
}

pub trait PluginService: Send + Sync {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<crate::plugins::ManifestEntry>, wefton_foundation::core_error::WeftonError>;
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<crate::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError>;
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<crate::plugins::ProbeReport, wefton_foundation::core_error::WeftonError>;
}
