use super::ServiceHandles;

impl crate::intake::IntakeService for ServiceHandles {
    fn intake_decision(
        &self,
        _candidate_id: &str,
    ) -> Result<crate::intake::IntakeDecision, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Intake)?.intake_decision(_candidate_id)
    }
    fn server_catalog(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::intake::ServerCatalogEntry>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.server_catalog(_project_id)
    }
    fn open_authorized_service(
        &self,
        _decision: &crate::intake::IntakeDecision,
    ) -> Result<crate::intake::AuthorizedService, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Intake)?.open_authorized_service(_decision)
    }
    fn propose(
        &self,
        _project_id: &str,
        _actor: &str,
        _proposal: &crate::intake::IntakeProposal,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.propose(_project_id, _actor, _proposal)
    }
    fn decide(
        &self,
        _kind: crate::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _decision: crate::intake::IntakeState,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.decide(_kind, _id, _principal, _decision, _rationale)
    }
    fn revoke(
        &self,
        _kind: crate::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.revoke(_kind, _id, _principal, _rationale)
    }
    fn replay(
        &self,
        _kind: crate::intake::IntakeKind,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.replay(_kind, _project_id, _actor)
    }
    fn list(
        &self,
        _kind: crate::intake::IntakeKind,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Intake)?.list(_kind, _project_id)
    }
    fn issue_agent_token(
        &self,
        _project_id: &str,
        _agent_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Intake)?.issue_agent_token(_project_id, _agent_id, _ttl_seconds)
    }
}
