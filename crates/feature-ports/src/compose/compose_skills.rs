use super::ServiceHandles;

impl crate::skills::SkillService for ServiceHandles {
    fn approved_versions(
        &self,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<
        Vec<crate::skills::ApprovedContentVersion>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Skills)?.approved_versions(_context)
    }
    fn route(
        &self,
        _request: &crate::skills::RouteRequest,
    ) -> Result<crate::skills::RouteResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Skills)?.route(_request)
    }
    fn read(
        &self,
        _request: &crate::skills::ReadRequest,
    ) -> Result<crate::skills::SkillPage, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Skills)?.read(_request)
    }
    fn datasets(
        &self,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<Vec<crate::skills::SkillDataset>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Skills)?.datasets(_context)
    }
    fn package(
        &self,
        _context: &crate::skills::SkillCallContext,
        _skill_id: &str,
    ) -> Result<crate::skills::SkillPackage, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Skills)?.package(_context, _skill_id)
    }
}
