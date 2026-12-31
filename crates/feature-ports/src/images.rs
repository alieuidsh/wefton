#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateVerification;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectEnvironment;

pub trait ImageService: Send + Sync {
    fn verify_candidate(
        &self,
        _candidate_id: &str,
    ) -> Result<crate::images::CandidateVerification, wefton_foundation::core_error::WeftonError>;
    fn project_environment(
        &self,
        _project_id: &str,
    ) -> Result<crate::images::ProjectEnvironment, wefton_foundation::core_error::WeftonError>;
}
