#[derive(Clone)]
pub struct StateInputs {
    pub state: std::sync::Arc<dyn crate::store::StatePorts>,
    pub filesystem: std::sync::Arc<dyn crate::filesystem::FilesystemPort>,
    pub folder_guard: std::sync::Arc<dyn crate::filesystem::LocalFolderGuard>,
    pub token_issuer: std::sync::Arc<dyn crate::credentials::AgentTokenIssuer>,
    pub token_verifier: std::sync::Arc<dyn crate::credentials::AgentTokenVerifier>,
    pub held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    pub data_dir: std::path::PathBuf,
}
