use std::sync::Arc;
use wefton_contracts::usage_records::RuntimeProbeContextInput;
use wefton_execution_ports::transport::RuntimeProbeInputPort;
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[derive(Clone)]
pub(crate) struct SelectedFacts {
    pub runtime: String,
    pub artifact_runtime: String,
    pub version_hash: Option<String>,
    pub manifest_revision: String,
    pub mode: String,
    pub protocol_version: Option<String>,
    pub isolation_profile: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}
pub(crate) trait SelectedSource: Send + Sync {
    fn selected(&self) -> Result<Option<SelectedFacts>, WeftonError>;
}
fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "service dependency unavailable".into(),
        details: Default::default(),
    }
}
pub(crate) struct Reader {
    source: Arc<dyn SelectedSource>,
    signin: Arc<dyn SigninService>,
    os: String,
    arch: String,
}
impl Reader {
    pub(crate) fn new(
        source: Arc<dyn SelectedSource>,
        signin: Arc<dyn SigninService>,
        os: String,
        arch: String,
    ) -> Self {
        Self {
            source,
            signin,
            os,
            arch,
        }
    }
}
impl RuntimeProbeInputPort for Reader {
    fn context(&self, runtime: &str) -> Result<RuntimeProbeContextInput, WeftonError> {
        let facts = self.source.selected()?.ok_or_else(unavailable)?;
        if facts.runtime != runtime || facts.artifact_runtime != runtime {
            return Err(unavailable());
        }
        let version_hash = facts.version_hash.ok_or_else(unavailable)?;
        let auth_principal =
            super::principal::read_principal(&Arc::downgrade(&self.signin), runtime)?;
        Ok(RuntimeProbeContextInput {
            runtime: facts.runtime,
            version_hash,
            manifest_revision: facts.manifest_revision,
            mode: facts.mode,
            protocol_version: facts.protocol_version,
            os: self.os.clone(),
            arch: self.arch.clone(),
            isolation_profile: facts.isolation_profile,
            auth_principal,
            model: facts.model,
            effort: facts.effort,
        })
    }
}
