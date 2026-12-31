use crate::app_entry::probe_inputs::{SelectedFacts, SelectedSource};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "service dependency unavailable".into(),
        details: Default::default(),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SelectedLaunchKey {
    data_root: PathBuf,
    project_id: Option<String>,
    runtime: String,
    launch_ordinal: u64,
    scope: Option<wefton_execution_ports::transport::LaunchScope>,
}

impl SelectedLaunchKey {
    pub(crate) fn new(
        data_root: PathBuf,
        project_id: Option<String>,
        runtime: String,
        launch_ordinal: u64,
    ) -> Self {
        Self {
            data_root,
            project_id,
            runtime,
            launch_ordinal,
            scope: None,
        }
    }
    pub(crate) fn new_scoped(
        data_root: PathBuf,
        scope: wefton_execution_ports::transport::LaunchScope,
        runtime: String,
        launch_ordinal: u64,
    ) -> Self {
        Self {
            data_root,
            project_id: Some(scope.project_id.clone()),
            runtime,
            launch_ordinal,
            scope: Some(scope),
        }
    }
}

pub(crate) struct SelectedLaunchDescription {
    key: SelectedLaunchKey,
    facts: Option<SelectedFacts>,
    scoped_facts: Option<wefton_execution_ports::transport::ScopedRuntimeProbeContext>,
}
impl SelectedLaunchDescription {
    pub(crate) fn scoped(
        &self,
    ) -> Option<&wefton_execution_ports::transport::ScopedRuntimeProbeContext> {
        self.scoped_facts.as_ref()
    }
}

pub(crate) struct SelectedDescriptionStore {
    key: SelectedLaunchKey,
    description: OnceLock<Arc<SelectedLaunchDescription>>,
}
impl SelectedDescriptionStore {
    pub(crate) fn new(key: SelectedLaunchKey) -> Self {
        Self {
            key,
            description: OnceLock::new(),
        }
    }
}

pub(crate) struct SelectedDescriptionWriter {
    store: Arc<SelectedDescriptionStore>,
}
impl SelectedDescriptionWriter {
    pub(crate) fn new(store: Arc<SelectedDescriptionStore>) -> Self {
        Self { store }
    }

    pub(crate) fn persist(self, description: SelectedLaunchDescription) -> Result<(), WeftonError> {
        if description.key != self.store.key {
            return Err(unavailable());
        }
        self.store
            .description
            .set(Arc::new(description))
            .map_err(|_| unavailable())
    }
}

fn unverified(field: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: "selected launch is unverified".into(),
        details: [
            (
                "reason".into(),
                JsonValue::String("selected_launch_unverified".into()),
            ),
            ("field".into(), JsonValue::String(field.into())),
        ]
        .into_iter()
        .collect(),
    }
}

#[derive(Default)]
pub(crate) struct SelectedLaunchOwners {
    reader: Option<Arc<dyn wefton_execution_ports::transport::ScopedRuntimeProbeInputPort>>,
    data_root: Option<PathBuf>,
}
impl SelectedLaunchOwners {
    pub(crate) fn new(
        reader: Arc<dyn wefton_execution_ports::transport::ScopedRuntimeProbeInputPort>,
        data_root: PathBuf,
    ) -> Self {
        Self {
            reader: Some(reader),
            data_root: Some(data_root),
        }
    }

    pub(crate) fn session_runtime(
        state: &dyn wefton_state_ports::store::StatePorts,
        session_project: Option<&str>,
        session_id: &str,
    ) -> Result<(String, String), WeftonError> {
        let project = session_project
            .filter(|project| !project.is_empty())
            .ok_or_else(|| WeftonError {
                code: ErrorCode::PluginNotReady,
                message: "session project is unavailable".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("session_project_missing".into()),
                )]
                .into_iter()
                .collect(),
            })?;
        if session_id.is_empty() {
            return Err(unverified("session_id"));
        }
        let store = state.project_store(project)?;
        let sessions = store.list("runtime-sessions", &|row| matches!(row.fields.get("runtimeSessionId"), Some(JsonValue::String(id)) if id == session_id))?;
        if sessions.len() != 1 {
            return Err(unverified("session_id"));
        }
        let agent = &sessions[0].id;
        let record = store
            .get("agents", agent)?
            .ok_or_else(|| unverified("agent_id"))?;
        if !matches!(record.fields.get("projectId"), Some(JsonValue::String(id)) if id == project) {
            return Err(unverified("project_id"));
        }
        Ok((
            agent.clone(),
            super::startup_probe::selected_runtime(store, agent)?,
        ))
    }

    pub(crate) fn current(
        &self,
        key: &SelectedLaunchKey,
    ) -> Result<Option<SelectedLaunchDescription>, WeftonError> {
        let catalog = wefton_environment_rules::native_catalog::native_catalog()
            .map_err(|_| unverified("runtime_records"))?;
        let matching: Vec<_> = catalog
            .profiles
            .iter()
            .filter_map(|profile| {
                let JsonValue::Object(row) = profile else {
                    return None;
                };
                match row.get("runtime_id") {
                    Some(JsonValue::String(runtime)) if runtime == &key.runtime => Some(row),
                    _ => None,
                }
            })
            .collect();
        if matching.len() != 1 {
            return Err(unverified("runtime_id"));
        }

        let Some(JsonValue::Array(capabilities)) = matching[0].get("capabilities") else {
            return Err(unverified("capabilities"));
        };
        for required in ["send_turn", "stream_events"] {
            if !capabilities
                .iter()
                .any(|value| matches!(value, JsonValue::String(name) if name == required))
            {
                return Err(unverified("capabilities"));
            }
        }
        let scope = key
            .scope
            .as_ref()
            .ok_or_else(|| unverified("launch_scope"))?;
        if scope.agent_id.is_empty()
            || scope.session_id.is_empty()
            || key.project_id.as_deref() != Some(scope.project_id.as_str())
        {
            return Err(unverified("launch_scope"));
        }
        if self.data_root.as_ref() != Some(&key.data_root) {
            return Err(unverified("data_root"));
        }
        let reader = self
            .reader
            .as_ref()
            .ok_or_else(|| unverified("scoped_reader"))?;
        let facts = reader.context(scope, &key.runtime)?;
        if facts.scope != *scope || facts.runtime_id != key.runtime {
            return Err(unverified("launch_scope"));
        }
        Ok(Some(SelectedLaunchDescription {
            key: key.clone(),
            facts: None,
            scoped_facts: Some(facts),
        }))
    }
}

pub(crate) struct SelectedRuntimeFactSupplier {
    store: Arc<SelectedDescriptionStore>,
    owners: Arc<SelectedLaunchOwners>,
}
impl SelectedRuntimeFactSupplier {
    pub(crate) fn new(
        store: Arc<SelectedDescriptionStore>,
        owners: Arc<SelectedLaunchOwners>,
    ) -> Self {
        Self { store, owners }
    }
}
impl SelectedSource for SelectedRuntimeFactSupplier {
    fn selected(&self) -> Result<Option<SelectedFacts>, WeftonError> {
        let pinned = self.store.description.get().ok_or_else(unavailable)?;
        let current = self
            .owners
            .current(&self.store.key)?
            .ok_or_else(unavailable)?;
        let a = pinned.facts.as_ref().ok_or_else(unavailable)?;
        let b = current.facts.as_ref().ok_or_else(unavailable)?;
        if pinned.key != self.store.key
            || current.key != self.store.key
            || a.runtime != b.runtime
            || a.artifact_runtime != b.artifact_runtime
            || a.version_hash != b.version_hash
            || a.manifest_revision != b.manifest_revision
            || a.mode != b.mode
            || a.protocol_version != b.protocol_version
            || a.isolation_profile != b.isolation_profile
            || a.model != b.model
            || a.effort != b.effort
        {
            return Err(unavailable());
        }
        Ok(Some(b.clone()))
    }
}

pub(crate) fn publish_selected_launch(
    store: Arc<SelectedDescriptionStore>,
    owners: &SelectedLaunchOwners,
) -> Result<(), WeftonError> {
    let description = owners.current(&store.key)?.ok_or_else(unavailable)?;
    SelectedDescriptionWriter::new(store).persist(description)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key() -> SelectedLaunchKey {
        SelectedLaunchKey {
            data_root: "/root".into(),
            project_id: None,
            runtime: "r".into(),
            launch_ordinal: 1,
            scope: None,
        }
    }
    fn description(key: SelectedLaunchKey) -> SelectedLaunchDescription {
        SelectedLaunchDescription {
            key,
            facts: Some(SelectedFacts {
                runtime: "r".into(),
                artifact_runtime: "r".into(),
                version_hash: Some("h".into()),
                manifest_revision: "v".into(),
                mode: "native".into(),
                protocol_version: None,
                isolation_profile: "i".into(),
                model: None,
                effort: None,
            }),
            scoped_facts: None,
        }
    }
    #[test]
    fn shipped_profile_requires_launch_scope() {
        let mut selected = key();
        selected.runtime = "openai.codex".into();
        let error = match SelectedLaunchOwners::default().current(&selected) {
            Err(error) => error,
            Ok(_) => panic!("missing launch scope must be refused"),
        };
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("selected_launch_unverified".into()))
        );
        assert_eq!(
            error.details.get("field"),
            Some(&JsonValue::String("launch_scope".into()))
        );
    }
    #[test]
    fn writer_rejects_wrong_key_and_replacement() {
        let store = Arc::new(SelectedDescriptionStore::new(key()));
        let mut other = key();
        other.launch_ordinal += 1;
        assert!(
            SelectedDescriptionWriter::new(store.clone())
                .persist(description(other))
                .is_err()
        );
        assert!(store.description.get().is_none());
        assert!(
            SelectedDescriptionWriter::new(store.clone())
                .persist(description(key()))
                .is_ok()
        );
        let original = store.description.get().unwrap().clone();
        assert!(
            SelectedDescriptionWriter::new(store.clone())
                .persist(description(key()))
                .is_err()
        );
        assert!(Arc::ptr_eq(&original, store.description.get().unwrap()));
        assert!(
            SelectedRuntimeFactSupplier::new(store, Arc::new(SelectedLaunchOwners::default()))
                .selected()
                .is_err()
        );
    }
}
