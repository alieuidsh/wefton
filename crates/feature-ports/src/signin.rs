#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPlan {
    pub status_command: String,
    pub status_args: Vec<String>,
    pub login_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginStatus {
    pub signed_in: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialReference;

pub trait SigninService: Send + Sync {
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<crate::signin::LoginPlan, wefton_foundation::core_error::WeftonError>;
    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<crate::signin::LoginStatus, wefton_foundation::core_error::WeftonError>;
    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<crate::signin::CredentialReference, wefton_foundation::core_error::WeftonError>;
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<crate::signin::LoginStoreRecord>, wefton_foundation::core_error::WeftonError>;
}

pub struct LoginStoreRecord {
    pub label: String,
    pub created: Option<std::time::SystemTime>,
    pub in_use: bool,
    pub owned: bool,
}
